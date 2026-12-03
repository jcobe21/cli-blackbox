# bbx: first startup file of a recorded zsh (ADR 008).
#
# bbx starts zsh with ZDOTDIR set to its own folder ($__bbx_dir), so zsh
# reads this file instead of the user's .zshenv. The lines above, written
# by bbx, put back the ZDOTDIR the user had. Load their .zshenv as zsh
# would have, note where it leaves ZDOTDIR (their .zshrc is there), then
# point zsh at bbx's folder again so that it reads bbx's .zshrc next.
if [[ -r ${ZDOTDIR:-$HOME}/.zshenv ]]; then
    builtin source "${ZDOTDIR:-$HOME}/.zshenv"
fi
if (( ${+ZDOTDIR} )); then
    __bbx_user_zdotdir=$ZDOTDIR
    if [[ ${(t)ZDOTDIR} == *export* ]]; then
        __bbx_user_zdotdir_x=1
    fi
fi
# Not exported, so programs started before bbx's .zshrc runs don't see it.
unset ZDOTDIR
ZDOTDIR=$__bbx_dir
