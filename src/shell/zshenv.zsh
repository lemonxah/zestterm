if [[ -n ${ZESTTERM_ZDOTDIR+set} ]]; then
  export ZDOTDIR=$ZESTTERM_ZDOTDIR
else
  unset ZDOTDIR
fi
unset ZESTTERM_ZDOTDIR

if [[ -o interactive ]]; then
  _zestterm-line() {
    builtin print -rn -- $'\e]7877;'"$1;$CURSOR;${#BUFFER}"$'\a' >$TTY
  }

  _zestterm-redraw() {
    emulate -L zsh
    _zestterm-line line
  }

  _zestterm-finish() {
    emulate -L zsh
    _zestterm-line end
  }

  _zestterm-wrap() {
    zle "_zestterm-$WIDGET" -f nolast -N -- "$@"
    if [[ $WIDGET == zle-line-finish ]]; then
      _zestterm-finish
    else
      _zestterm-redraw
    fi
  }

  _zestterm-hook() {
    local -a hooks
    zstyle -a zle-$1 widgets hooks
    if (( $#hooks )) && [[ ${widgets[zle-$1]-user:azhw:zle-$1} != user:azhw:zle-$1 ]]; then
      zle -A zle-$1 _zestterm-zle-$1
      zle -N zle-$1 _zestterm-wrap
    else
      add-zle-hook-widget $1 $2
    fi
  }

  _zestterm-edit() {
    emulate -L zsh
    local edit outcome=refused
    local -i start end cursor
    zle .bracketed-paste edit
    if [[ $edit == undo ]]; then
      zle .undo
      outcome=edited
    elif [[ $edit == <->\;<->\;<->\;* ]]; then
      start=${edit%%;*} edit=${edit#*;}
      end=${edit%%;*} edit=${edit#*;}
      cursor=${edit%%;*} edit=${edit#*;}
      if (( start <= end && end <= ${#BUFFER} )) &&
        [[ ${BUFFER[start+1,end]} == "${edit[1,end-start]}" ]]; then
        BUFFER=${BUFFER[1,start]}${edit[end-start+1,-1]}${BUFFER[end+1,-1]}
        CURSOR=$cursor
        outcome=edited
      fi
    fi
    zle -R
    _zestterm-line $outcome
  }

  _zestterm-start() {
    emulate -L zsh
    precmd_functions=(${precmd_functions:#_zestterm-start})
    unfunction _zestterm-start
    [[ -t 0 && -n $TTY ]] || return 0
    local keymap
    autoload -Uz add-zle-hook-widget
    zle -N _zestterm-edit
    for keymap in emacs viins vicmd; do
      bindkey -M $keymap '\e[7877~' _zestterm-edit
    done
    _zestterm-hook line-init _zestterm-redraw
    _zestterm-hook line-pre-redraw _zestterm-redraw
    _zestterm-hook line-finish _zestterm-finish
  }

  typeset -ga precmd_functions
  precmd_functions+=(_zestterm-start)
fi

if [[ -r ${ZDOTDIR-$HOME}/.zshenv ]]; then
  source ${ZDOTDIR-$HOME}/.zshenv
fi
