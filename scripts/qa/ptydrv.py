#!/usr/bin/env python3
"""Small PTY driver for black-box testing `bbx start`.

Library use (from scripts/qa/):
    from ptydrv import Env, Sess
    env = Env()                       # fresh temp HOME + BBX_DATA_DIR + work dir
    s = Sess(env, "title")            # spawns `bbx start title` on a PTY
    s.wait_prompt()
    out = s.run("echo hi")            # types the line, waits for the next prompt
    s.close()                         # types exit, waits for the process
    env.events(); env.bbx("report", "last"); env.cleanup()
Set BBX=/path/to/bbx (default: target/release/bbx relative to the repo root).
Everything lives under a fresh temp dir; nothing touches ~/.local/share.
"""
import os, pty, select, time, signal, struct, fcntl, termios, tempfile, shutil, json, subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BBX = os.environ.get("BBX", os.path.join(ROOT, "target/release/bbx"))
PROMPT = "QAPROMPT> "


class Env:
    def __init__(self, bashrc=None, real_home=None):
        self.tmp = tempfile.mkdtemp(prefix="bbxqa-")
        self.home = real_home or os.path.join(self.tmp, "home")
        self.data = os.path.join(self.tmp, "data")
        os.makedirs(self.data, exist_ok=True)
        if not real_home:
            os.makedirs(self.home, exist_ok=True)
            rc = bashrc if bashrc is not None else f"PS1='{PROMPT}'\n"
            with open(os.path.join(self.home, ".bashrc"), "w") as f:
                f.write(rc)
        self.work = os.path.join(self.tmp, "work")
        os.makedirs(self.work, exist_ok=True)

    def vars(self, extra=None):
        e = dict(HOME=self.home, PATH="/usr/local/bin:/usr/bin:/bin", SHELL="/bin/bash",
                 TERM="xterm-256color", BBX_DATA_DIR=self.data, LANG="C.UTF-8")
        if extra:
            e.update(extra)
        return e

    def sessions(self):
        d = os.path.join(self.data, "sessions")
        return sorted(os.path.join(d, x) for x in os.listdir(d)) if os.path.isdir(d) else []

    def events(self, i=-1):
        out = []
        with open(os.path.join(self.sessions()[i], "events.jsonl"), errors="replace") as f:
            for l in f:
                try:
                    out.append(json.loads(l))
                except Exception:
                    out.append({"_bad": l})
        return out

    def bbx(self, *args, extra=None, **kw):
        return subprocess.run([BBX, *args], env=self.vars(extra), capture_output=True,
                              text=True, errors="replace", **kw)

    def report(self, ref="last"):
        r = self.bbx("report", ref)
        p = os.path.join(self.sessions()[-1], "report.md")
        return r, (open(p, errors="replace").read() if os.path.exists(p) else None)

    def cleanup(self):
        shutil.rmtree(self.tmp, ignore_errors=True)


class Sess:
    def __init__(self, env, title="qa", args=(), extra_env=None, rows=30, cols=100, cwd=None, bbx_args=None):
        self.env = env
        self.buf = b""
        self.log = b""
        self.status = None
        argv = [BBX, "start", *args, title] if bbx_args is None else [BBX, *bbx_args]
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(cwd or env.work)
            os.execve(BBX, argv, env.vars(extra_env))
        self.pid, self.fd = pid, fd
        self.resize(rows, cols)

    def resize(self, rows, cols):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def _read(self, timeout):
        r, _, _ = select.select([self.fd], [], [], timeout)
        if not r:
            return False
        try:
            d = os.read(self.fd, 65536)
        except OSError:
            d = b""
        if not d:
            raise EOFError
        self.buf += d
        self.log += d
        return True

    def expect(self, pat, timeout=10, consume=True):
        """Wait until `pat` (bytes/str, or compiled bytes regex) appears; return bytes up to and incl. it."""
        if isinstance(pat, str):
            pat = pat.encode()
        end = time.time() + timeout
        while True:
            if isinstance(pat, bytes):
                i, n = self.buf.find(pat), len(pat)
            else:
                m = pat.search(self.buf)
                i, n = (m.start(), m.end() - m.start()) if m else (-1, 0)
            if i >= 0:
                out = self.buf[: i + n]
                if consume:
                    self.buf = self.buf[i + n:]
                return out
            left = end - time.time()
            if left <= 0:
                raise TimeoutError(f"timeout waiting for {pat!r}; tail={self.buf[-300:]!r}")
            try:
                self._read(min(left, 0.5))
            except EOFError:
                raise EOFError(f"EOF waiting for {pat!r}; tail={self.buf[-300:]!r}")

    def wait_prompt(self, timeout=15):
        return self.expect(PROMPT, timeout)

    def send(self, s):
        os.write(self.fd, s.encode() if isinstance(s, str) else s)

    def run(self, line, timeout=15):
        self.send(line + "\n")
        return self.wait_prompt(timeout)

    def drain(self, secs=0.3):
        try:
            while self._read(secs):
                pass
        except EOFError:
            pass

    def alive(self):
        if self.status is not None:
            return False
        p, st = os.waitpid(self.pid, os.WNOHANG)
        if p:
            self.status = st
            return False
        return True

    def exit_code(self):
        st = self.status
        return os.WEXITSTATUS(st) if os.WIFEXITED(st) else -os.WTERMSIG(st)

    def wait(self, timeout=10):
        end = time.time() + timeout
        while time.time() < end:
            if not self.alive():
                return self.exit_code()
            try:
                self._read(0.1)
            except EOFError:
                time.sleep(0.05)
        raise TimeoutError("process did not exit")

    def close(self, timeout=10):
        if self.alive():
            self.send("exit\n")
        try:
            return self.wait(timeout)
        finally:
            try:
                os.close(self.fd)
            except OSError:
                pass

    def kill(self, sig):
        os.kill(self.pid, sig)

    def hard_cleanup(self):
        try:
            os.kill(self.pid, signal.SIGKILL)
        except OSError:
            pass
