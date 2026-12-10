# bbx shell integration for bash.
#
# `bbx start` runs `bash --rcfile <generated file>`; that file sets
# __bbx_nonce and then contains this script. The markers printed here are
# stripped by bbx before you see them. Format and rationale:
# docs/decisions/002-shell-integration-markers.md

# Behave like a normal interactive bash first: load the user's own config.
if [[ -f ~/.bashrc ]]; then
    . ~/.bashrc
fi

[[ $- == *i* && -n ${__bbx_nonce-} ]] || return 0

# Sets __bbx_escaped to $1 with \ ; and control characters written as \xNN, so
# a value can never end a marker early. Pure bash, no subprocess.
__bbx_escape() {
    local LC_ALL=C s="$1" out='' c hex i bs='\'
    s=${s//"$bs"/"${bs}x5c"}
    s=${s//;/"${bs}x3b"}
    if [[ $s == *[[:cntrl:]]* ]]; then
        for ((i = 0; i < ${#s}; i++)); do
            c=${s:i:1}
            if [[ $c == [[:cntrl:]] ]]; then
                printf -v hex '\\x%02x' "'$c"
                out+=$hex
            else
                out+=$c
            fi
        done
        s=$out
    fi
    __bbx_escaped=$s
}

# Prints one marker. Fields must already be escaped. Goes to /dev/tty so it
# still reaches bbx if the shell's own stdout has been redirected.
__bbx_marker() {
    local IFS=';'
    printf '\033]6973;%s;%s\007' "$__bbx_nonce" "$*" 2>/dev/null >/dev/tty
}

# Sets __bbx_trap to the command in $1, the output of `trap -p NAME` (or
# empty), so we can chain an existing trap instead of replacing it. The
# caller runs `trap -p` itself: inside a function bash hides the DEBUG trap
# (only functions with the trace attribute see it).
__bbx_trap_command() {
    __bbx_trap=
    if [[ -n $1 ]]; then
        eval "set -- ${1#trap -- }"
        __bbx_trap=$1
    fi
}

# Sets __bbx_debug to our DEBUG trap, with $1 (the trap that was there, if
# any) chained first. That one doesn't run for bbx's own prompt code and
# functions: tools that time commands with it (starship, VS Code's shell
# integration) would take them for the user's next command.
__bbx_debug_with() {
    local nl=$'\n'
    __bbx_debug=__bbx_preexec
    if [[ -n $1 ]]; then
        __bbx_debug="case \${FUNCNAME[0]-}\$BASH_COMMAND in __bbx_*) ;; *)$nl$1$nl;; esac$nl$__bbx_debug"
    fi
}

__bbx_hist_re='^ *([0-9]+)[* ] (.*)$'
__bbx_armed=0     # 1 from the end of PROMPT_COMMAND until a command line starts
__bbx_running=0   # 1 while a command line we reported is running
__bbx_ack_owed=0  # answers bbx sent after we stopped waiting (used before bash 4.0)
__bbx_next_hist=  # history number the next command line gets if it is saved
__bbx_read=0      # set to 1 by PS0 once bash has read a line at the prompt
__bbx_ps0_on=0    # 1 while PS0 carries our part, so __bbx_read can be trusted
__bbx_trapped=0   # 1 once our DEBUG trap ran for __bbx_reattach at this prompt

# Our part of PS0. bash expands PS0 after it has read a command line and
# before running it, never on Ctrl-D (end of input). Expanding the
# subscript sets __bbx_read=1; the element doesn't exist, so it prints
# nothing (the `-` keeps `set -u` happy). PS0 needs bash 4.4.
__bbx_ps0='${__bbx_none[__bbx_read=1]-}'

# bash version as one number (5.2 -> 502). macOS still ships bash 3.2, so
# newer features are used only where they exist:
#   4.0  `read -t 0` tells whether input is waiting
#   4.1  `exec {var}<>file` picks a free file descriptor
#   4.4  PS0
#   5.1  $HISTCMD usable in PROMPT_COMMAND and traps (it reads 1 before);
#        PROMPT_COMMAND can be an array
__bbx_version=$((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1]))

# DEBUG trap: runs before every simple command, but only the first one after
# the prompt is a new command line.
__bbx_preexec() {
    # Tells __bbx_reattach that this trap is still installed.
    [[ $BASH_COMMAND == __bbx_reattach ]] && __bbx_trapped=1
    [[ $__bbx_armed == 1 ]] || return 0
    # Tab completion and `bind -x` widgets run code at the prompt too.
    [[ -n ${COMP_LINE-} || -n ${READLINE_POINT-} ]] && return 0
    # With `set -T` the trap also runs inside functions, ours included (e.g.
    # __bbx_on_exit after Ctrl-D); a line of ours is never the user's.
    [[ ${FUNCNAME[1]-} == __bbx_* ]] && return 0
    # No line was read since the prompt, and this isn't PROMPT_COMMAND
    # coming round again: a trap is running at the prompt, e.g. the EXIT
    # trap after Ctrl-D or a hangup. $BASH_COMMAND still names the previous
    # command, so reporting it would log a phantom copy of it (QA-01).
    # Stay armed for the user's next line.
    if [[ $__bbx_read == 0 && $__bbx_ps0_on == 1 && $BASH_COMMAND != __bbx_precmd ]]; then
        return 0
    fi
    # Without PS0 (bash before 4.4), a trap at the prompt still shows up
    # here. Up to bash 4.2, $BASH_COMMAND then names the last line of
    # __bbx_arm, which no line typed at the prompt can be. (bash 4.3 names
    # the previous command instead, so there Ctrl-D still logs a phantom.)
    if [[ $__bbx_ps0_on == 0 && $BASH_COMMAND == 'return "$__bbx_arm_status"' ]]; then
        return 0
    fi
    __bbx_armed=0

    local cmd line saved=0
    line=$(HISTTIMEFORMAT='' builtin history 1)
    if [[ $line =~ $__bbx_hist_re && ${BASH_REMATCH[1]} == "$__bbx_next_hist" ]]; then
        saved=1
        cmd=${BASH_REMATCH[2]}
    fi
    if [[ $BASH_COMMAND == __bbx_precmd ]]; then
        # The prompt is being drawn again without a trapped command: either
        # nothing ran (empty line, Ctrl-C) or the line had no simple command
        # at top level (a function definition, `( ... )`). The latter is in
        # history: report it now; __bbx_precmd then ends it with its status.
        # Its output came before this marker, so it isn't attributed to it.
        [[ $saved == 1 ]] || return 0
    elif [[ $saved == 0 ]]; then
        # Another tool's prompt code, before or after ours (bash-preexec
        # puts its own first and last at every prompt): no line was read
        # yet, so stay armed for it.
        if __bbx_in_prompt_command "$BASH_COMMAND"; then
            __bbx_armed=1
            return 0
        fi
        # Not saved to history (e.g. HISTCONTROL=ignorespace or ignoredups).
        cmd=$BASH_COMMAND
    fi
    __bbx_escape "$cmd"
    cmd=$__bbx_escaped
    __bbx_escape "$PWD"
    __bbx_send_start "$cmd" "$__bbx_escaped"
    __bbx_running=1
}

# Sends the "command starts" marker with the escaped command line and folder.
# With --track-files it then waits, at most 2 s, for bbx to answer that it
# has looked at the files the command names, so even an instant change like
# `echo x >> file` is seen "before" (ADR 003).
__bbx_send_start() {
    if [[ -n ${__bbx_ack_fd-} ]]; then
        local reply
        # Answers left over from a wait that timed out. Before bash 4.0
        # `read -t 0` always fails, so there they are counted instead.
        if ((__bbx_version >= 400)); then
            while read -r -t 0 -u "$__bbx_ack_fd"; do
                read -r -u "$__bbx_ack_fd" reply
            done
        else
            while ((__bbx_ack_owed > 0)) && read -r -t 1 -u "$__bbx_ack_fd" reply; do
                __bbx_ack_owed=$((__bbx_ack_owed - 1))
            done
        fi
        __bbx_marker C "$1" "$2"
        read -r -t 2 -u "$__bbx_ack_fd" reply || __bbx_ack_owed=$((__bbx_ack_owed + 1))
    else
        __bbx_marker C "$1" "$2"
    fi
    return 0
}

# Reports that the running command line finished with status $1.
__bbx_done() {
    if [[ $__bbx_running == 1 ]]; then
        __bbx_running=0
        __bbx_marker D "$1"
    fi
}

# First in PROMPT_COMMAND: reports the finished command and hands its exit
# status on unchanged to the rest of the prompt code.
__bbx_precmd() {
    local status=$?
    __bbx_done "$status"
    return "$status"
}

# EXIT trap. $1 is $BASH_COMMAND as the trap began: what was running when
# the shell began to exit (read in the trap itself, because before bash 5.1
# it changes inside functions). Only `exit`/`logout` really finished; if a
# signal (e.g. a hangup) ended the shell during another command, $? is
# meaningless, so that command is left as "never finished" (ADR 001) rather
# than given a made-up status.
__bbx_on_exit() {
    local status=$?
    case $1 in
    exit | 'exit '* | logout | 'logout '* | 'builtin exit'*) __bbx_done "$status" ;;
    esac
    return "$status"
}

# Keeps our part in PS0 at every prompt, so a PS0 the user sets later is
# extended, not lost. With `shopt -u promptvars` bash would print PS0 as
# it is, so our part is taken out and __bbx_read is not trusted.
__bbx_watch_ps0() {
    ((__bbx_version >= 404)) || return 0
    if shopt -q promptvars; then
        [[ ${PS0-} == *"$__bbx_ps0"* ]] || PS0=${PS0-}$__bbx_ps0
        __bbx_ps0_on=1
    else
        [[ ${PS0-} == *"$__bbx_ps0"* ]] && PS0=${PS0//"$__bbx_ps0"/}
        __bbx_ps0_on=0
    fi
    return 0
}

# Sets __bbx_next_hist to the number after the newest history entry, for
# bash before 5.1 (no usable $HISTCMD; costs one subshell per prompt).
__bbx_next_hist_from_list() {
    local line
    line=$(HISTTIMEFORMAT='' builtin history 1)
    if [[ $line =~ $__bbx_hist_re ]]; then
        __bbx_next_hist=$((BASH_REMATCH[1] + 1))
    else
        __bbx_next_hist=1
    fi
}

# True if $1 is one of the commands in PROMPT_COMMAND (its lines, their
# `;`-separated parts, or its elements): the DEBUG trap runs for the prompt.
__bbx_in_prompt_command() {
    local IFS=$'\n' nl=$'\n' pc line
    pc="${PROMPT_COMMAND[*]}$nl"
    pc=${pc//;/$nl}
    while [[ $pc == *"$nl"* ]]; do
        line=${pc%%"$nl"*}
        pc=${pc#*"$nl"}
        line=${line#"${line%%[![:space:]]*}"}
        line=${line%"${line##*[![:space:]]}"}
        [[ -n $line && $line == "$1" ]] && return 0
    done
    return 1
}

# Next to last in PROMPT_COMMAND: puts __bbx_preexec back at the end of the
# DEBUG trap if another tool replaced it. bash-preexec (before bash 5.3)
# installs its own trap at the first prompt and then calls ours only for
# some lines: the first one of the session and lines without a simple
# command (a function definition, `( ... )`) were lost. It has the trace
# attribute so that `trap` here reads and sets the shell's DEBUG trap; the
# check costs no subprocess while our trap is in place.
__bbx_reattach() {
    local status=$? __bbx_trap __bbx_debug
    if [[ $__bbx_trapped != 1 ]]; then
        __bbx_trap_command "$(trap -p DEBUG)"
        if [[ $__bbx_trap != *__bbx_preexec ]]; then
            __bbx_debug_with "$__bbx_trap"
            trap "$__bbx_debug" DEBUG
        fi
    fi
    __bbx_trapped=0
    return "$status"
}
declare -ft __bbx_reattach

# Last in PROMPT_COMMAND: from here on, the next DEBUG trap is the user's.
# Armed last, so that with `set -T` our own lines here aren't taken for it.
__bbx_arm() {
    local __bbx_arm_status=$?
    if ((__bbx_version >= 501)); then
        __bbx_next_hist=$HISTCMD
    else
        __bbx_next_hist_from_list
    fi
    __bbx_read=0
    __bbx_watch_ps0
    __bbx_armed=1
    return "$__bbx_arm_status"
}

# Before bash 5.1 only the first element of an array PROMPT_COMMAND runs,
# and that is what $PROMPT_COMMAND names, so the string form covers it.
if ((__bbx_version >= 501)) && [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
    PROMPT_COMMAND=(__bbx_precmd "${PROMPT_COMMAND[@]}" __bbx_reattach __bbx_arm)
else
    PROMPT_COMMAND=__bbx_precmd$'\n'${PROMPT_COMMAND-}$'\n'__bbx_reattach$'\n'__bbx_arm
fi

# Existing traps run first for DEBUG (they may rely on $_) and last for EXIT
# (ours must see the exit status first).
__bbx_nl=$'\n'
__bbx_trap_command "$(trap -p DEBUG)"
__bbx_debug_with "$__bbx_trap"
trap "$__bbx_debug" DEBUG
__bbx_trap_command "$(trap -p EXIT)"
trap "__bbx_on_exit \"\$BASH_COMMAND\"${__bbx_trap:+$__bbx_nl$__bbx_trap}" EXIT
unset __bbx_trap __bbx_nl __bbx_debug

# With --track-files, bbx answers on a private pipe (path set by the rcfile).
# Opened read-write so opening never blocks. Bash before 4.1 can't pick a
# free descriptor itself (`{var}<>`), so there it gets a fixed, high one.
if [[ -n ${__bbx_ack-} ]]; then
    if ((__bbx_version >= 401)); then
        exec {__bbx_ack_fd}<>"$__bbx_ack" || unset __bbx_ack_fd
    else
        __bbx_ack_fd=62
        exec 62<>"$__bbx_ack" || unset __bbx_ack_fd
    fi
fi
