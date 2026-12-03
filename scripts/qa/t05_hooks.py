#!/usr/bin/env python3
"""Common real-world ways user code interferes with bbx's hooks (venv, direnv, starship-like, nested shells)."""
import os, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *
from t02_signals import summary


def case(name, setup, extra_rc=""):
    e = Env(bashrc=f"PS1='{PROMPT}'\n{extra_rc}")
    s = Sess(e, name)
    s.wait_prompt()
    for l in setup:
        s.run(l)
    s.run("echo MARK1"); s.run("false"); s.run("echo MARK2")
    s.close()
    cmds = [ev["cmd"] for ev in e.events() if ev["type"] == "command"]
    seen = [m for m in ("echo MARK1", "false", "echo MARK2") if m in cmds]
    r, rep = e.report()
    print(f"{name:28} recorded {len(seen)}/3  report_rc={r.returncode}  warn={'warning' in (r.stderr + (rep or '')).lower()}")
    e.cleanup()


case("baseline", [])
case("PROMPT_COMMAND-overwrite", ["PROMPT_COMMAND='echo pc'"])
case("PROMPT_COMMAND-prepend", ["PROMPT_COMMAND='echo pc;'\"$PROMPT_COMMAND\""])
case("PROMPT_COMMAND-append", ["PROMPT_COMMAND=\"$PROMPT_COMMAND;echo pc\""])
case("trap-DEBUG-overwrite", ["trap 'true' DEBUG"])
case("trap-EXIT-overwrite", ["trap 'echo bye' EXIT"])
case("set -T/ functrace", ["set -T"])
case("bashrc overwrites PC (rc)", [], extra_rc="PROMPT_COMMAND='history -a'\n")
case("bashrc overwrites DEBUG (rc)", [], extra_rc="trap 'true' DEBUG\n")
case("bashrc: PS1 with \\$(cmd)", [], extra_rc="PS1='$(echo QA)PROMPT> '\n") if False else None
case("subshell bash", ["bash --norc -i <<<'echo inner'"])
case("source script w/ set -e", ["echo 'set -e' > /tmp/bbxqa_se.sh; . /tmp/bbxqa_se.sh; set +e"])
case("shopt -s extdebug", ["shopt -s extdebug"])
case("set -u unset var", ["set -u", "echo $NOPE_X; set +u"]) if False else None
