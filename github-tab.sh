# Sourced at the end of fast-rc.sh in a tab that bashtab's GitHub page opened:
# signs in to GitHub, or clones repositories into the current folder. The tab
# is an ordinary Git Bash afterwards.
#
# BASHTAB_GITHUB  "login", or "clone owner/name owner/name ..."
# BASHTAB_GH      path of gh.exe

__gbt_github() {
  local IFS=' ' gh=$BASHTAB_GH repo name n=0
  local -a todo=($BASHTAB_GITHUB) failed=()
  local what=${todo[0]}
  todo=("${todo[@]:1}")

  if [[ $what == login ]]; then
    "$gh" auth login --hostname github.com --web &&
      printf '\n\e[32m%s\e[0m\n' "로그인했어요. 'GitHub 저장소' 탭으로 돌아가면 목록이 나와요."
    return
  fi

  for repo in "${todo[@]}"; do
    name=${repo#*/}
    printf '\n\e[36m[%d/%d] %s\e[0m\n' $((++n)) ${#todo[@]} "$repo"
    if [[ -e ./$name ]]; then
      printf '\e[33m%s\e[0m\n' "'$name' 폴더가 이미 있어서 받지 않았어요."
      failed+=("$repo")
    elif ! "$gh" repo clone "$repo"; then
      failed+=("$repo")
    fi
  done

  printf '\n\e[32m%s\e[0m\n' "$((n - ${#failed[@]}))개를 받았어요."
  ((${#failed[@]})) && printf '\e[33m%s\e[0m\n' "받지 못한 것: ${failed[*]}"
  # a single one: go straight to work in it
  ((n == 1 && ${#failed[@]} == 0)) && cd "./$name"
}
__gbt_github
unset -f __gbt_github
unset BASHTAB_GITHUB BASHTAB_GITHUB_SH BASHTAB_GH
