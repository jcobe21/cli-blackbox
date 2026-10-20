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

# Sets __bbx_trap to the command currently installed for trap $1 (or empty),
# so we can chain it instead of replacing it.
__bbx_get_trap() {
    local def
    def=$(trap -p "$1")
    __bbx_trap=
    if [[ -n $def ]]; then
        eval "set -- ${def#trap -- }"
        __bbx_trap=$1
    fi
}

__bbx_hist_re='^ *([0-9]+)[* ] (.*)$'
__bbx_armed=0     # 1 from the end of PROMPT_COMMAND until a command line starts
__bbx_running=0   # 1 while a command line we reported is running
__bbx_next_hist=  # history number the next command line gets if it is saved

# DEBUG trap: runs before every simple command, but only the first one after
# the prompt is a new command line.
__bbx_preexec() {
    [[ $__bbx_armed == 1 ]] || return 0
    # Tab completion and `bind -x` widgets run code at the prompt too.
    [[ -n ${COMP_LINE-} || -n ${READLINE_POINT-} ]] && return 0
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
        # Answers left over from a wait that timed out.
        while read -r -t 0 -u "$__bbx_ack_fd"; do
            read -r -u "$__bbx_ack_fd" reply
        done
        __bbx_marker C "$1" "$2"
        read -r -t 2 -u "$__bbx_ack_fd" reply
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

# EXIT trap. $BASH_COMMAND still names what was running when the shell began
# to exit. Only `exit`/`logout` really finished; if a signal (e.g. a hangup)
# ended the shell during another command, $? is meaningless, so that command
# is left as "never finished" (ADR 001) rather than given a made-up status.
__bbx_on_exit() {
    local status=$?
    case $BASH_COMMAND in
    exit | 'exit '* | logout | 'logout '* | 'builtin exit'*) __bbx_done "$status" ;;
    esac
    return "$status"
}

# Last in PROMPT_COMMAND: from here on, the next DEBUG trap is the user's.
__bbx_arm() {
    local status=$?
    __bbx_armed=1
    __bbx_next_hist=$HISTCMD
    return "$status"
}

if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
    PROMPT_COMMAND=(__bbx_precmd "${PROMPT_COMMAND[@]}" __bbx_arm)
else
    PROMPT_COMMAND=__bbx_precmd$'\n'${PROMPT_COMMAND-}$'\n'__bbx_arm
fi

# Existing traps run first for DEBUG (they may rely on $_) and last for EXIT
# (ours must see the exit status first).
__bbx_nl=$'\n'
__bbx_get_trap DEBUG
trap "${__bbx_trap:+$__bbx_trap$__bbx_nl}__bbx_preexec" DEBUG
__bbx_get_trap EXIT
trap "__bbx_on_exit${__bbx_trap:+$__bbx_nl$__bbx_trap}" EXIT
unset __bbx_trap __bbx_nl

# With --track-files, bbx answers on a private pipe (path set by the rcfile).
# Opened read-write so opening never blocks.
if [[ -n ${__bbx_ack-} ]]; then
    exec {__bbx_ack_fd}<>"$__bbx_ack" || unset __bbx_ack_fd
fi
