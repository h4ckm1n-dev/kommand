[ -f ~/.bashrc ] && . ~/.bashrc
unset K_RC HISTFILE
k_prompt() {
  local s=$? c=32
  [ "$s" = 0 ] || c=31
  case $PWD in
    /) K_DIR=/ ;;
    "$HOME") K_DIR='~' ;;
    /*/*) K_DIR="…/${PWD##*/}" ;;
    *) K_DIR=$PWD ;;
  esac
  # the last line is the one edited: its glyph is drawn over a space bash has counted, whatever the locale
  PS1='\[\e]2;${K_KEY} in bash\a\]\n${K_HEAD} via \e[1;32mbash\e[0m \e[1;35m${K_DIR}\e[0m\n \[\010\e[1;'$c'm\357\201\224\e[0m\] '
}
PROMPT_COMMAND=k_prompt
