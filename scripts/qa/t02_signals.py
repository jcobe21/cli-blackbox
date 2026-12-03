#!/usr/bin/env python3
"""Signals / abuse scenarios. Each scenario is independent; prints a one-line verdict + evidence.
Usage: t02_signals.py [scenario-name ...]"""
import os, sys, time, signal, re, traceback
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *


def summary(e):
    out = []
    for ev in e.events():
        if ev.get("_bad"):
            out.append("BAD:" + ev["_bad"][:60]); continue
        t = ev["type"]
        if t == "command_start": out.append(f"S[{ev['cmd'][:40]!r}]")
        elif t == "command": out.append(f"C[{ev['cmd'][:40]!r} rc={ev['exit_code']}]")
        elif t == "session_end": out.append(f"END rc={ev.get('exit_code')}")
        else: out.append(t)
    return " ".join(out)


def sc_ctrlc_prompt():
    e = Env(); s = Sess(e); s.wait_prompt()
    s.send("\x03"); s.wait_prompt(); s.run("echo after")
    s.send("sleep 30\n"); time.sleep(0.5); s.send("\x03"); s.wait_prompt(); s.run("echo z")
    return e, s, s.close()


def sc_ctrlz():
    e = Env(); s = Sess(e); s.wait_prompt()
    s.send("sleep 30\n"); time.sleep(0.5); s.send("\x1a"); s.wait_prompt()
    s.run("jobs"); s.run("bg"); s.run("fg %1 >/dev/null & sleep 0.1; kill %1; echo done")
    return e, s, s.close()


def sc_exec_bash():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("echo before")
    s.send("exec bash\n"); s.wait_prompt(); s.run("echo after_exec")
    return e, s, s.close()


def sc_exec_sleep():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("echo before")
    s.send("exec sleep 1\n")
    return e, s, s.wait(10)


def sc_kill9_shell():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("echo before")
    s.send("kill -9 $$\n")
    return e, s, s.wait(10)


def sc_term_mid():
    e = Env(); s = Sess(e); s.wait_prompt(); s.send("sleep 60\n"); time.sleep(0.5)
    s.kill(signal.SIGTERM); return e, s, s.wait(10)


def sc_hup_mid():
    e = Env(); s = Sess(e); s.wait_prompt(); s.send("sleep 60\n"); time.sleep(0.5)
    s.kill(signal.SIGHUP); return e, s, s.wait(10)


def sc_kill9_bbx():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("echo hi"); s.send("sleep 60\n"); time.sleep(0.5)
    s.kill(signal.SIGKILL); rc = s.wait(10)
    time.sleep(0.5)
    ps = os.popen(f"pgrep -f 'sleep 60' | head").read()
    return e, s, f"{rc} leftover_sleep_pids={ps.split()}"


def sc_close_master():
    e = Env(); s = Sess(e); s.wait_prompt(); s.send("sleep 60\n"); time.sleep(0.5)
    os.close(s.fd)
    t = time.time()
    while s.alive() and time.time() - t < 10: time.sleep(0.1)
    return e, s, f"alive={s.alive()} after {time.time()-t:.1f}s rc={s.exit_code() if not s.alive() else None}"


def sc_resize_storm():
    e = Env(); s = Sess(e); s.wait_prompt()
    for i in range(300): s.resize(10 + i % 40, 40 + i % 100)
    s.resize(33, 77); time.sleep(0.2); s.drain()
    r = s.run("stty size")
    return e, s, r.decode(errors="replace").strip().splitlines()[-2:] and s.close()


def sc_set_e():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("set -e"); s.send("false\n")
    try: s.expect("x", 2)
    except Exception: pass
    return e, s, s.wait(10) if not s.alive() else s.close()


def sc_trap_override():
    e = Env(); s = Sess(e); s.wait_prompt()
    s.run("trap 'echo mytrap' DEBUG"); s.run("echo a"); s.run("trap - DEBUG"); s.run("echo b")
    s.run("trap 'echo bye' EXIT"); s.run("echo c")
    return e, s, s.close()


def sc_promptcommand_clear():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("echo a"); s.run("PROMPT_COMMAND="); s.run("echo b"); s.run("false"); s.run("echo c")
    return e, s, s.close()


def sc_unset_hooks():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("echo a")
    s.run("unset -f __bbx_precmd __bbx_preexec __bbx_arm"); s.run("echo b"); s.run("echo c")
    return e, s, s.close()


def sc_histcontrol():
    e = Env(); s = Sess(e); s.wait_prompt()
    s.run("HISTCONTROL=ignoreboth"); s.run(" echo hidden1"); s.run("echo dup"); s.run("echo dup"); s.run("echo dup")
    s.run("set +o history; echo nohist"); s.run("set -o history"); s.run("HISTSIZE=0; echo hs0"); s.run("unset HISTFILE; echo z")
    return e, s, s.close()


def sc_vi_mode():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("set -o vi")
    s.send("echo vi1\x1bkk"); s.send("\n"); s.wait_prompt(); s.run("echo vi2")
    return e, s, s.close()


def sc_nested():
    e = Env(); s = Sess(e); s.wait_prompt()
    r = s.run("bbx_bin=$(command -v bbx || true); " + BBX + " start nested; echo rc=$?")
    return e, s, (r.decode(errors="replace")[-300:], s.close(), len(e.sessions()))


def sc_forged_osc():
    e = Env(); s = Sess(e); s.wait_prompt()
    s.run("printf '\\e]133;A\\a\\e]133;C\\a\\e]6973;x;D;0\\a\\e]6973;;C;evil;/\\a'")
    s.run("printf '\\e]6973;abc;C;fake\\\\x20cmd;/tmp\\a'")
    s.run("echo ok")
    return e, s, s.close()


def sc_nul_binary():
    e = Env(); s = Sess(e); s.wait_prompt()
    s.run("printf 'a\\0b\\0c\\n'"); s.run("head -c 20000 /dev/urandom"); s.run("echo ok"); s.run("head -c 5000 /dev/urandom | base64 -w0")
    return e, s, s.close()


def sc_bigoutput():
    e = Env(); s = Sess(e); s.wait_prompt()
    t = time.time()
    s.send("head -c 52428800 /dev/zero | tr '\\0' 'a' | fold -w 80; echo END\n")
    end = time.time() + 300
    while time.time() < end:
        s._read(1.0) if True else None
        s.log = s.log[-4096:]  # do not keep 50 MB in the driver
        if b"\r\nEND\r\n" in s.buf[-8192:] and s.buf.rstrip().endswith(PROMPT.strip().encode()):
            break
        s.buf = s.buf[-8192:]
    el = time.time() - t
    pid = [p for p in os.listdir('/proc') if p.isdigit() and os.path.exists(f'/proc/{p}/stat') and open(f'/proc/{p}/stat').read().split()[3] == '1' and False]
    rss = re.search(r"VmRSS:\s+(\d+)", open(f"/proc/{s.pid}/status").read()).group(1)
    rc = s.close()
    size = os.path.getsize(e.sessions()[0] + "/output.raw")
    return e, s, f"elapsed={el:.1f}s rss_kb={rss} raw={size} rc={rc}"


def sc_two_parallel():
    e = Env(); a = Sess(e, "A"); b = Sess(e, "B"); a.wait_prompt(); b.wait_prompt()
    for i in range(5): a.run(f"echo A{i}"); b.run(f"echo B{i}")
    ra, rb = a.close(), b.close()
    return e, a, (ra, rb, [os.path.basename(x) for x in e.sessions()])


def sc_session_deleted():
    e = Env(); s = Sess(e); s.wait_prompt(); s.run("echo a")
    shutil.rmtree(e.sessions()[0]); s.run("echo b"); r = s.run("echo c")
    rc = s.close()
    return e, s, f"rc={rc} tail={s.log[-200:]!r}"


def sc_readonly_data():
    e = Env(); os.makedirs(e.data + "/sessions"); os.chmod(e.data + "/sessions", 0o555)
    s = Sess(e)
    try: s.expect("$", 3)
    except Exception: pass
    rc = s.wait(10) if not s.alive() or True else None
    return e, s, (rc, s.log[:300])


def sc_ulimit_f():
    e = Env(); s = Sess(e, bbx_args=None, extra_env=None); s.wait_prompt()
    return e, s, "see sc_ulimit_f2"


def sc_ulimit_f2():
    # run bbx with a small file-size limit via a wrapper bash
    e = Env()
    import pty as _p
    pid, fd = _p.fork()
    if pid == 0:
        os.chdir(e.work)
        os.execve("/bin/bash", ["bash", "-c", f"ulimit -f 20; exec {BBX} start ulim"], e.vars())
    s = Sess.__new__(Sess); s.env = e; s.buf = b""; s.log = b""; s.status = None; s.pid = pid; s.fd = fd
    try:
        s.wait_prompt(10)
        s.send("seq 1 100000\n"); time.sleep(2); s.drain(1)
        s.send("echo alive\n"); s.drain(1)
        res = b"alive" in s.log[-200:]
        s.send("exit\n"); rc = s.wait(10)
        return e, s, f"shell_alive_after={res} rc={rc} tail={s.log[-200:]!r} rawsize={os.path.getsize(e.sessions()[0]+'/output.raw')}"
    except Exception as ex:
        return e, s, f"EXC {ex}"


def sc_long_line():
    e = Env(); s = Sess(e); s.wait_prompt()
    s.run("echo " + "y" * 200000, timeout=30); s.run("echo ok")
    return e, s, s.close()


def sc_bashrc_fail():
    e = Env(bashrc="PS1='QAPROMPT> '\nset -e\nfalse\nexit 3\n"); s = Sess(e)
    try: s.wait_prompt(5)
    except Exception as ex: pass
    return e, s, s.wait(10)


SCEN = {k[3:]: v for k, v in list(globals().items()) if k.startswith("sc_")}

if __name__ == "__main__":
    names = sys.argv[1:] or list(SCEN)
    for n in names:
        print("=" * 8, n, flush=True)
        try:
            e, s, res = SCEN[n]()
            print("result:", res)
            if e.sessions():
                try: print("events:", summary(e)[:700])
                except Exception as ex: print("events: ERR", ex)
                for i in range(len(e.sessions())):
                    pass
            print("data:", e.tmp)
        except Exception:
            traceback.print_exc()
        sys.stdout.flush()
