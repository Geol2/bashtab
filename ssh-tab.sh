# Runs in an SSH tab: connects to $BASHTAB_SSH_HOST and offers to connect
# again when the connection fails or drops.

export PATH="/mingw64/bin:/usr/local/bin:/usr/bin:/bin:$PATH"
export LANG="${LANG:-ko_KR.UTF-8}"
export TERM=xterm-256color

while :; do
  ssh -- "$BASHTAB_SSH_HOST"
  # 255 is ssh's own error; anything else is how the remote shell ended
  [[ $? -ne 255 ]] && exit 0
  # forget what was typed into the dead connection
  while read -rsn1 -t 0.05 _; do :; done
  printf '\n\e[33m%s\e[0m\n' "접속이 안 되거나 끊겼어요.  Enter: 다시 접속   q: 탭 닫기"
  while :; do
    IFS= read -rsn1 key || exit 0
    case $key in
      '') break ;;
      q | Q) exit 0 ;;
    esac
  done
done
