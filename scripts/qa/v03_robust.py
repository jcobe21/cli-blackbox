#!/usr/bin/env python3
"""Robustness as a user (2026-11-27): Ctrl-C, Ctrl-D, vi and less, a command
that prints a lot, kill -9 then `bbx report`, two sessions at once.

Run from the repo root:  BBX=target/debug/bbx python3 scripts/qa/v03_robust.py
"""
import os, sys, re, json, time, signal
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import Env, Sess, BBX

INSIDE = {"PATH": f"{os.path.dirname(os.path.abspath(BBX))}:/usr/local/bin:/usr/bin:/bin"}
results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok)))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f"   [{detail}]" if detail and not ok else ""))


def events(path):
    return [json.loads(l) for l in open(os.path.join(path, "events.jsonl"))]


def cmds(ev):
    return [(x.get("cmd"), x.get("exit_code")) for x in ev if x["type"] == "command"]


env = Env()

# --- Ctrl-C at the prompt, mid-line, mid-command; Ctrl-D ------------------
s = Sess(env, "ctrl keys", extra_env=INSIDE); s.wait_prompt()
s.send("\x03"); s.wait_prompt()                     # at an empty prompt
s.send("echo half-typed"); time.sleep(0.2); s.send("\x03"); s.wait_prompt()
s.send("sleep 20\n"); time.sleep(0.5); s.send("\x03"); s.wait_prompt()
s.send("yes | head -c 50000000 | cat > /dev/null; sleep 20\n"); time.sleep(0.5); s.send("\x03"); s.wait_prompt()
s.run("echo after")
s.send("\x04"); rc = s.wait()
ev = events(env.sessions()[-1]); cl = cmds(ev)
starts = [x["cmd"] for x in ev if x["type"] == "command_start"]
check("Ctrl-C at empty prompt or on a half-typed line: nothing recorded", not any(c and "half-typed" in c for c, _ in cl), str(cl))
check("Ctrl-C on sleep: 130", ("sleep 20", 130) in cl, str(cl))
check("Ctrl-C on a compound line: 130", any(c and c.startswith("yes |") and e == 130 for c, e in cl), str(cl))
check("recording goes on after Ctrl-C", ("echo after", 0) in cl)
check("Ctrl-D ends the session with rc 0", rc == 0 and ev[-1]["type"] == "session_end")
check("Ctrl-D: no phantom 'never finished' copy (QA-01)", len(starts) == len(cl), f"starts={starts} cmds={[c for c, _ in cl]}")
env.bbx("report", "last")
rep = open(os.path.join(env.sessions()[-1], "report.md")).read()
summary = [l for l in rep.splitlines() if "command" in l and l.startswith("- ")][:1]
print("   report summary after Ctrl-D:", summary)

# --- vi and less ------------------------------------------------------------
with open(os.path.join(env.work, "notes.txt"), "w") as f:
    f.write("\n".join(f"line {i}" for i in range(1, 200)) + "\n")
s = Sess(env, "tui", args=["--track-files"], extra_env=INSIDE); s.wait_prompt()
s.send("vi notes.txt\n"); time.sleep(0.8)
s.send("ggOadded by vi\x1b"); time.sleep(0.2); s.send(":wq\r"); s.wait_prompt()
s.send("less notes.txt\n"); time.sleep(0.6); s.send(" "); time.sleep(0.2); s.send("G"); time.sleep(0.2)
s.resize(40, 120); time.sleep(0.3); s.send("q"); s.wait_prompt()
out = s.run("stty size")
check("resize after less reaches the shell", b"40 120" in out, out[-80:])
s.run("echo still fine")
s.close()
ev = events(env.sessions()[-1]); cl = cmds(ev)
check("vi and less recorded with exit 0", ("vi notes.txt", 0) in cl and ("less notes.txt", 0) in cl, str(cl))
vi_files = [x.get("files") for x in ev if x["type"] == "command" and x["cmd"] == "vi notes.txt"]
check("vi edit tracked with a diff", vi_files and vi_files[0] and vi_files[0][0].get("change") == "modified", str(vi_files))
env.bbx("report", "last")
rep = open(os.path.join(env.sessions()[-1], "report.md")).read()
check("report notes full-screen programs instead of their screen", "line 150" not in rep and re.search(r"full-screen", rep, re.I))
check("report: vi change replayed with patch", "patch" in rep)
showv = env.bbx("show", "last", "--cmd", "1").stdout
print("   show --cmd 1 (vi):", repr(showv[:120]))

# --- A command that prints a lot -------------------------------------------
s = Sess(env, "big output", extra_env=INSIDE); s.wait_prompt()
t0 = time.time()
s.run("seq 1 400000; echo error: disk almost full; seq 1 1000", timeout=120)
dt = time.time() - t0
s.run("echo done")
s.close()
d = env.sessions()[-1]
raw = os.path.getsize(os.path.join(d, "output.raw"))
t0 = time.time(); r = env.bbx("report", "last"); rt = time.time() - t0
rep = open(os.path.join(d, "report.md")).read()
check("big output: recorded", ("echo done", 0) in cmds(events(d)))
check("big output: report keeps the error line and trims", "error: disk almost full" in rep and len(rep) < 30000, f"{len(rep)} bytes")
r2 = env.bbx("show", "last", "--cmd", "1")
check("show --cmd 1 prints all of it", r2.stdout.count("\n") > 400000, r2.stdout.count("\n"))
print(f"   {raw / 1e6:.1f} MB output.raw, typed->prompt {dt:.1f}s, report {rt:.2f}s, report.md {len(rep)} bytes")

# --- kill -9 of bbx, then report -------------------------------------------
s = Sess(env, "killed", extra_env=INSIDE); s.wait_prompt()
s.run("echo before the crash")
s.run("bbx note 'about to crash'")
s.send("sleep 30\n"); time.sleep(0.5)
s.kill(signal.SIGKILL); time.sleep(0.5)
s.alive()
d = env.sessions()[-1]
ev = events(d)
check("kill -9: events up to the crash readable", ("echo before the crash", 0) in cmds(ev) and any(x["type"] == "note" for x in ev))
check("kill -9: no session_end", ev[-1]["type"] != "session_end")
lst = env.bbx("list").stdout
check("kill -9: list says unfinished", any("killed" in l and "unfinished" in l for l in lst.splitlines()), lst)
r = env.bbx("report", "last")
rep = open(os.path.join(d, "report.md")).read() if r.returncode == 0 else ""
check("kill -9: report works and warns", r.returncode == 0 and re.search(r"(unfinished|did not end|cut off|never finished)", rep, re.I), r.stderr)
check("kill -9: sleep shown as never finished", "sleep 30" in rep)
r = env.bbx("note", "--session", "last", "afterwards")
check("kill -9: note --session last on the killed session", r.returncode == 0, r.stderr)
r = env.bbx("show", "last", "--color", "never")
check("kill -9: show works", r.returncode == 0 and "afterwards" in r.stdout, r.stderr)
time.sleep(0.5)
sockdir = os.path.join(os.environ.get("XDG_RUNTIME_DIR", "/run/user/%d" % os.getuid()), "bbx")
print("   socket dir after kill -9:", sorted(os.listdir(sockdir)) if os.path.isdir(sockdir) else "none")
for l in rep.splitlines():
    if re.search(r"unfinished|cut off|did not end|never finished", l, re.I):
        print("   report:", l[:150]); break

# --- Two sessions at once, notes to the right one --------------------------
a = Sess(env, "session A", extra_env=INSIDE); a.wait_prompt()
b = Sess(env, "session B", extra_env=INSIDE); b.wait_prompt()
a.run("echo in A"); b.run("echo in B")
a.run("bbx note note for A"); b.run("bbx note note for B")
a.run("echo 'piped A' | bbx note -"); b.run("bbx attach /etc/hostname")
a.run("bbx note second for A")
rm_live = env.bbx("rm", "-y", os.path.basename(env.sessions()[-1]))  # B, recording elsewhere
rmB = rm_live.returncode
a.close(); b.close() if b.alive() else None
dirs = {os.path.basename(p): p for p in env.sessions()}
da = [p for n, p in dirs.items() if n.endswith("session-a")]
db = [p for n, p in dirs.items() if n.endswith("session-b")]
ea = events(da[0]) if da else []
notes_a = [x["text"] for x in ea if x["type"] == "note"]
check("two sessions: A got exactly its notes", notes_a == ["note for A", "piped A", "second for A"], str(notes_a))
if db:
    eb = events(db[0])
    notes_b = [x["text"] for x in eb if x["type"] == "note"]
    check("two sessions: B got exactly its note and attachment", notes_b == ["note for B"] and any(x["type"] == "attachment" for x in eb), str(notes_b))
print(f"   bbx rm -y on B while B records in another PTY: rc={rmB}, B folder still there: {bool(db)}; stderr: {rm_live.stderr.strip()[:200]}")

fails = [n for n, ok in results if not ok]
print(f"\n{len(results) - len(fails)}/{len(results)} passed")
for f in fails:
    print("  failed:", f)
env.cleanup()
