# bbx shell integration for zsh.
#
# `bbx start` runs `zsh -i` with ZDOTDIR set to a private folder. Its
# .zshenv loads the user's own .zshenv (assets/hooks/zshenv.zsh); its
# .zshrc sets __bbx_nonce and then contains this script, which loads the
# user's .zshrc and adds the hooks. The markers are the same as bash.sh's
# and are stripped by bbx before you see them. Format: ADR 002; how zsh is
# set up: docs/decisions/008-zsh-support.md

# Point ZDOTDIR back where the user's files are, exported or not as they
# had it, so their .zshrc, plugins and compinit find their own files.
if (( ${+__bbx_user_zdotdir} )); then
    ZDOTDIR=$__bbx_user_zdotdir
    if (( ${+__bbx_user_zdotdir_x} )); then
        export ZDOTDIR
    fi
else
    unset ZDOTDIR
fi
# The system's zshrc ran while ZDOTDIR was bbx's folder. macOS's sets
# HISTFILE=${ZDOTDIR:-$HOME}/.zsh_history: keep history where it belongs.
if [[ -n ${__bbx_dir-} && ${HISTFILE-} == "$__bbx_dir"/* ]]; then
    HISTFILE=${ZDOTDIR:-$HOME}/${HISTFILE#"$__bbx_dir"/}
fi
unset __bbx_dir __bbx_user_zdotdir __bbx_user_zdotdir_x

typeset -gi __bbx_running=0   # 1 while a command line we reported is running
typeset -gi __bbx_may_exit=0  # 1 if that line can end the shell (`exit`, ...)
typeset -g __bbx_escaped=''
typeset -g __bbx_ack_fd=''

# The functions are defined before the user's .zshrc is loaded, so its
# aliases can't change them, and each starts with `emulate -L zsh`, so its
# options (KSH_ARRAYS, SH_WORD_SPLIT, ...) don't either.

# Sets __bbx_escaped to $1 with \ ; and control characters written as \xNN,
# so a value can never end a marker early. Byte by byte (C locale, no
# multibyte), as the decoder in src/parser.rs expects. No subprocess.
__bbx_escape() {
    emulate -L zsh
    setopt no_multibyte
    local LC_ALL=C s=$1 bs='\' hex=0123456789abcdef c
    local -i i
    s=${s//"$bs"/${bs}x5c}
    s=${s//';'/${bs}x3b}
    if [[ $s == *[[:cntrl:]]* ]]; then
        for i in {1..31} 127; do
            c=${(#)i}
            [[ $s == *"$c"* ]] || continue
            s=${s//"$c"/${bs}x${hex[i/16+1]}${hex[i%16+1]}}
        done
    fi
    __bbx_escaped=$s
}

# Prints one marker. Fields must already be escaped. Goes to /dev/tty so it
# still reaches bbx if the shell's own stdout has been redirected (prompt
# frameworks do that while they load).
__bbx_marker() {
    emulate -L zsh
    builtin printf '\e]6973;%s;%s\a' "$__bbx_nonce" "${(j:;:)@}" 2>/dev/null >/dev/tty
}

# preexec hook: zsh has read a command line and is about to run it. $1 is
# the line as typed (after history expansion, before aliases), the same
# text bash's hook takes from `history 1`, also when the line isn't saved
# (HIST_IGNORE_SPACE). With history off it is empty; then $3, the full text
# zsh runs (aliases expanded), is used. $2 is shortened, so never used.
__bbx_preexec() {
    emulate -L zsh
    setopt extended_glob
    local cmd=${1:-$3} w prev=';'
    cmd=${${cmd##[[:space:]]##}%%[[:space:]]##}
    # Does the line run `exit` (or `logout`, `bye`) as a command? Only then
    # does __bbx_zshexit report it finished. Looked for in $3 too, where
    # aliases are expanded (`alias q=exit`), as bash's hook sees them.
    __bbx_may_exit=0
    for w in ${(z)cmd} ';' ${(z)3}; do
        if [[ $w == (exit|logout|bye) &&
            $prev == (';'|'&&'|'||'|'|'|'|&'|'&'|'&!'|'&|'|'{'|'('|'!'|then|do|else|builtin|command) ]]; then
            __bbx_may_exit=1
            break
        fi
        prev=$w
    done
    __bbx_escape "$cmd"
    cmd=$__bbx_escaped
    __bbx_escape "$PWD"
    __bbx_send_start "$cmd" "$__bbx_escaped"
    __bbx_running=1
}

# Sends the "command starts" marker with the escaped command line and folder.
# With --track-files it then waits, at most 2 s, for bbx to answer that it
# has looked at the files the command names (ADR 003), as in bash.sh.
__bbx_send_start() {
    emulate -L zsh
    if [[ -n $__bbx_ack_fd ]]; then
        local reply
        # Answers left over from a wait that timed out.
        while read -r -t 0 reply <&$__bbx_ack_fd; do :; done
        __bbx_marker C "$1" "$2"
        read -r -t 2 reply <&$__bbx_ack_fd
    else
        __bbx_marker C "$1" "$2"
    fi
    return 0
}

# Reports that the running command line finished with status $1.
__bbx_done() {
    if (( __bbx_running )); then
        __bbx_running=0
        __bbx_marker D "$1"
    fi
}

# precmd hook, first in precmd_functions so the end is marked before the
# user's prompt code prints anything. zsh gives every precmd hook the
# command's $? (and restores it after each), so the order doesn't change
# what the user's hooks see.
__bbx_precmd() {
    local -i ret=$?
    emulate -L zsh
    __bbx_done $ret
}

# zshexit hook. `exit 3` ends the shell without another prompt, so its end
# is sent here; $? is then the shell's exit status. A hangup while another
# command runs also comes here: that command is left "never finished"
# (ADR 001) rather than given a made-up status, as bash.sh does. Ctrl-D at
# the prompt runs no preexec, so nothing is running and nothing is sent.
# zsh also runs zshexit when a subshell calls `exit` (`(exit 3)`,
# `exit 5 | cat`, `{ exit 6 } &`): the shell itself goes on, so the line
# isn't over (a background one could even end a later command).
__bbx_zshexit() {
    local -i ret=$?
    emulate -L zsh
    if (( __bbx_may_exit && ! ZSH_SUBSHELL )); then
        __bbx_done $ret
    fi
    return 0
}

# Adds the hooks after the user's .zshrc, so theirs are already in place:
# preexec and zshexit run after the user's, precmd first.
__bbx_install() {
    emulate -L zsh
    builtin autoload -Uz add-zsh-hook
    add-zsh-hook preexec __bbx_preexec
    add-zsh-hook zshexit __bbx_zshexit
    typeset -ga precmd_functions
    precmd_functions=(__bbx_precmd ${precmd_functions:#__bbx_precmd})
    # With --track-files, bbx answers on a private pipe (path set by the
    # .zshrc). Opened read-write so opening never blocks.
    if [[ -n ${__bbx_ack-} ]]; then
        exec {__bbx_ack_fd}<>"$__bbx_ack" || __bbx_ack_fd=''
    fi
}

# Behave like a normal interactive zsh: load the user's own config.
if [[ -r ${ZDOTDIR:-$HOME}/.zshrc ]]; then
    builtin source "${ZDOTDIR:-$HOME}/.zshrc"
fi

if [[ -o interactive && -n ${__bbx_nonce-} ]]; then
    __bbx_install
fi
