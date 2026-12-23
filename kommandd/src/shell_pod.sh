export K_KEY="$1" K_HEAD="$2" K_RC="$3"
into() { printf '\r\033[K\033]2;%s in %s\007' "$K_KEY" "$1"; }
if command -v bash >/dev/null 2>&1; then
  into bash
  bash -c 'exec bash --rcfile <(printf "%s\n" "$K_RC") -i'
else
  into sh
  unset K_RC
  ENV= HISTFILE= PS1='
${K_HEAD} via sh ${PWD}
${?#0}> ' sh -i
fi
s=$?
[ "$s" = 137 ] && exit 137
exit 0
