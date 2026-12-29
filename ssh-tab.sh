# Runs in an SSH tab: connects to $BASHTAB_SSH_HOST and offers to connect
# again when the connection fails or drops. With BASHTAB_SFTP set it copies
# files instead (sftp), here in the Downloads folder.

export PATH="/mingw64/bin:/usr/local/bin:/usr/bin:/bin:$PATH"
export LANG="${LANG:-ko_KR.UTF-8}"
export TERM=xterm-256color

connect() {
  if [[ -n $BASHTAB_SFTP ]]; then
    local host=$BASHTAB_SSH_HOST
    [[ $host == *:* ]] && host="[$host]" # not "server:path"
    sftp -- "$host"
  else
    ssh -- "$BASHTAB_SSH_HOST"
  fi
}

if [[ -n $BASHTAB_SFTP ]]; then
  printf '\e[36m%s\e[0m\n' "SFTP: $BASHTAB_SSH_HOST" \
    "  ls, cd 폴더      서버에서 보기, 이동 (이 PC에서는 lls, lcd)" \
    "  get 파일         받기 (받는 곳: $(pwd -W 2>/dev/null || pwd))" \
    "  put 파일         보내기 (파일을 창에 끌어다 놓으면 경로가 적혀요)" \
    "  get -r, put -r   폴더째,   bye   끝내기" ""
fi

while :; do
  connect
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
