#!/usr/bin/env bash
# CLI UX probe: prints each invocation, first lines of output, and bbx's own exit code.
# Usage: BBX=/path/to/bbx scripts/qa/t07_cli.sh
B=${BBX:-$(dirname "$0")/../../target/release/bbx}
export BBX_DATA_DIR=$(mktemp -d /tmp/bbxqa-cli-XXXX)
t() { echo "\$ bbx $*"; "$B" "$@" 2>&1 </dev/null | head -${N:-6}; echo "[rc=${PIPESTATUS[0]}]"; }
t
t --version
t -V
t strat x
t start
t start ""
t start "   "
t list extra
t list --help
t report
t report nope
t report last
t report ../../etc
t report ""
t report --llm x last
t report --llm
t note hi
t attach /etc/hostname
t show x
t help report
t help bogus
t --bogus
t report --help
t start -h
t start --track-files
echo '$ BBX_DATA_DIR=/proc/nope bbx list'; BBX_DATA_DIR=/proc/nope "$B" list 2>&1 | head -4; echo "[rc=${PIPESTATUS[0]}]"
echo '$ BBX_DATA_DIR= bbx list'; BBX_DATA_DIR= "$B" list 2>&1 | head -4; echo "[rc=${PIPESTATUS[0]}]"
echo '$ bbx start x </dev/null'; "$B" start x </dev/null 2>&1 | head -3; echo "[rc=${PIPESTATUS[0]}]"
echo '$ SHELL=/bin/zsh bbx start x (needs tty)'; SHELL=/bin/zsh "$B" start x 2>&1 </dev/null | head -3
ls "$BBX_DATA_DIR" "$BBX_DATA_DIR"/sessions 2>&1 | head
