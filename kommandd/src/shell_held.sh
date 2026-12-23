key=$1; shift
trap : INT
n=0
printf '\033[2mConnecting…\033[0m\r'
"$@"
code=$?
[ "$code" = 0 ] && exit 0
printf '\033[0m\033[?1047l\033[?25h\033[?1000l\033[?1002l\033[?1003l\033[?1006l\033[?2004l\033[?1004l'
printf '\n\033[31m[ended · exit code %s]\033[0m \033[2m↵ does what the line above offers · Esc closes\033[0m' "$code"
said() { printf '\033]2;%s %s %s\007' "$key" "$code" "$n"; }
said
stty -icanon -echo min 1 time 0 2>/dev/null
esc=$(printf '\033') cr=$(printf '\r')
while k=$(dd bs=1 count=1 2>/dev/null; printf x); do
  case $k in
    x) exit ;;
    "${esc}x") # Esc comes alone; an arrow or a mouse move is more bytes at once
      stty min 0 time 1 2>/dev/null
      more=$(dd bs=64 count=1 2>/dev/null; printf x)
      stty min 1 time 0 2>/dev/null
      [ "$more" = x ] && exit ;;
    "${cr}x" | "
x") n=$((n + 1)); said ;;
  esac
done
