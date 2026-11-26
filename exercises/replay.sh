#!/usr/bin/env bash
# Полное воспроизведение упражнений из documentation.md проекта Jakisheff/git
# (https://github.com/Jakisheff/git) средствами mgit — мини-git на Rust.
#
# Каждый раздел соответствует разделу documentation.md. В конце реальный git
# проверяет созданные репозитории: git fsck --strict, сравнение log и status.
#
# Запуск:  bash exercises/replay.sh
# Бинарник берётся из $MGIT (по умолчанию target/debug/mgit).

set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
MGIT=${MGIT:-"$SCRIPT_DIR/../target/debug/mgit"}
if [ -n "${REPLAY_ROOT:-}" ]; then
  ROOT=$REPLAY_ROOT
  mkdir -p "$ROOT"
else
  ROOT=$(mktemp -d "${TMPDIR:-/tmp}/mgit-replay.XXXXXX")
  trap 'rm -rf "$ROOT"' EXIT
fi

export GIT_AUTHOR_NAME="Exercise Runner"
export GIT_AUTHOR_EMAIL="exercise@example.com"
export GIT_COMMITTER_NAME="Exercise Runner"
export GIT_COMMITTER_EMAIL="exercise@example.com"

T0=$(date +%s)
n=0
commit_at() {
  n=$((n + 1))
  local t=$((T0 + n))
  export GIT_AUTHOR_DATE="$t +0500"
  export GIT_COMMITTER_DATE="$t +0500"
  "$@"
}

say()  { printf '\n\033[1m== %s\033[0m\n' "$*"; }
run()  { printf '$ %s\n' "$*"; sh -c "$*"; }

say "1. Setting Up Git"
run "mkdir '$ROOT/hello' && cd '$ROOT/hello'"
cd "$ROOT/hello"
run "$MGIT init"
# (mgit init сразу создаёт ветку main, отдельный branch -m не нужен)

say "2. Git Commits"
run "echo 'echo \"Hello, World\"' > hello.sh"
run "$MGIT add hello.sh"
commit_at $MGIT commit -m "Initial commit"
run "echo 'echo \"Hello, \$1\"' > hello.sh"
run "$MGIT add hello.sh"
commit_at $MGIT commit -m "Updated hello.sh to accept a command line argument"
run "echo '# default name' >> hello.sh"
run "$MGIT add hello.sh"
commit_at $MGIT commit -m "Added a comment"
run "echo 'name=\${1:-World}' >> hello.sh"
run "$MGIT add hello.sh"
commit_at $MGIT commit -m "Updated hello.sh with default name variable"

say "3. History"
run "$MGIT log --oneline"
run "$MGIT log --oneline -2"
run "$MGIT log --oneline --since='5 minutes ago'"
run "$MGIT log --pretty=format:'* %h %ad | %s%d [%an]' --date=short"

say "4. Check it out (Time Travel)"
FIRST=$($MGIT log --oneline | tail -1 | cut -d' ' -f1)
SECOND=$($MGIT log --oneline | tail -2 | head -1 | cut -d' ' -f1)
run "$MGIT checkout $FIRST"
run "$MGIT checkout $SECOND"
run "$MGIT checkout main"

say "5. TAG me"
run "$MGIT tag v1"
run "$MGIT tag v1-beta v1^"
run "$MGIT checkout v1-beta"
run "$MGIT checkout v1"
run "$MGIT tag"
run "$MGIT checkout main"

say "6. Changed your mind? (Reverts)"
run "echo 'junk' >> hello.sh"
run "$MGIT checkout -- hello.sh"
run "echo 'staged junk' >> hello.sh"
run "$MGIT add hello.sh"
run "$MGIT reset HEAD hello.sh"
run "$MGIT checkout -- hello.sh"
commit_at $MGIT revert HEAD
run "$MGIT tag oops"
commit_at $MGIT reset --hard v1
run "$MGIT tag -d oops"
run "$MGIT reflog expire --expire=now --all"
run "$MGIT gc --prune=now"
# amend: добавляем комментарий автора
run "echo '# author: Exercise Runner' >> hello.sh"
run "$MGIT add hello.sh"
commit_at $MGIT commit --amend -m "Updated hello.sh with default name variable"

say "7. Move it & Blobs"
run "mkdir lib"
run "$MGIT mv hello.sh lib/hello.sh"
run "printf 'run:\n\tbash lib/hello.sh\n' > Makefile"
run "$MGIT add Makefile"
commit_at $MGIT commit -m "Added Makefile"
run "$MGIT ls-tree HEAD"
run "$MGIT ls-tree -r HEAD"
run "$MGIT cat-file -p HEAD^{tree}"

say "8. Branching"
run "$MGIT checkout -b greet"
run "printf '#!/bin/bash\n\nGreeter() {\n  who=\"\$1\"\n  echo \"Hello, \$who\"\n}\n' > lib/greeter.sh"
run "$MGIT add lib/greeter.sh"
commit_at $MGIT commit -m "Added greeter.sh"
run "printf 'hello: lib/hello.sh\n\tbash lib/hello.sh\n' > Makefile"
run "printf '#!/bin/bash\necho \"What''s your name\"\nread my_name\necho \"Hello, \$my_name\"\n' > lib/hello.sh"
run "$MGIT add Makefile lib/hello.sh"
commit_at $MGIT commit -m "Updated hello.sh with interactive prompt"
run "$MGIT checkout main"
run "echo 'greeter says hello' > README.md"
run "$MGIT add README.md"
commit_at $MGIT commit -m "Added README.md"
run "$MGIT log --all --graph --oneline"

say "9. Conflicts, Merging and Rebasing"
run "$MGIT checkout greet"
commit_at $MGIT merge main
say "9a. Источник конфликта: обновляем lib/hello.sh на main"
run "$MGIT checkout main"
run "printf '#!/bin/bash\necho \"What''s your name?\"\nread my_name\necho \"Hello, \$my_name!\"\n' > lib/hello.sh"
run "$MGIT add lib/hello.sh"
commit_at $MGIT commit -m "Updated hello.sh with interactive prompt"
say "9b. Конфликт при merge main в greet"
run "$MGIT checkout greet"
PRE=$($MGIT log --oneline -1 | cut -d' ' -f1)
commit_at $MGIT merge main || true
say "9c. Разрешаем конфликт через --ours"
run "$MGIT checkout --ours lib/hello.sh"
run "$MGIT add lib/hello.sh"
commit_at $MGIT commit -m "Merged main, resolved conflict keeping ours"
run "$MGIT log --all --graph --oneline"

say "9d. Rebase: откат к пред-merge состоянию и rebase"
commit_at $MGIT reset --hard "$PRE"
run "$MGIT rebase main" || true
run "$MGIT checkout --ours lib/hello.sh"
run "$MGIT add lib/hello.sh"
commit_at $MGIT rebase --continue
run "$MGIT checkout main"
commit_at $MGIT merge greet

say "10. Local and Remote Repositories"
cd "$ROOT"
run "$MGIT clone hello cloned_hello"
cd "$ROOT/cloned_hello"
run "$MGIT remote -v"
cd "$ROOT/hello"
run "echo 'v2' > README.md"
run "$MGIT add README.md"
commit_at $MGIT commit -m "Changed README in original"
cd "$ROOT/cloned_hello"
run "$MGIT fetch"
commit_at $MGIT merge origin/main
run "$MGIT checkout greet"
# push в рабочую (не bare) копию на текущую ветку git и mgit запрещают,
# поэтому пушим только greet
run "$MGIT push origin greet"

say "11. Bare Repositories"
cd "$ROOT"
run "$MGIT clone --bare hello hello.git"
cd "$ROOT/hello"
run "$MGIT remote add shared ../hello.git"
run "echo 'v3 shared' > README.md"
run "$MGIT add README.md"
commit_at $MGIT commit -m "Changed README and pushing to shared"
run "$MGIT push shared main"
cd "$ROOT/cloned_hello"
run "$MGIT remote add shared ../hello.git"
commit_at $MGIT pull shared main

say "Проверка реальным git"
fail=0
for d in hello cloned_hello; do
  cd "$ROOT/$d"
  if ! git fsck --strict; then echo "FAIL: fsck $d"; fail=1; fi
  if ! diff <("$MGIT" log --oneline --all) <(git log --oneline --all) >/dev/null; then
    echo "FAIL: log mismatch in $d"; fail=1
  else
    echo "OK: mgit log == git log ($d)"
  fi
  if [ -n "$(git status --porcelain)" ]; then echo "FAIL: dirty worktree in $d"; fail=1; else echo "OK: clean worktree ($d)"; fi
  if ! diff <("$MGIT" status --porcelain) <(git status --porcelain) >/dev/null; then
    echo "FAIL: status mismatch in $d"; fail=1
  else
    echo "OK: mgit status == git status ($d)"
  fi
done
cd "$ROOT/hello.git"
if ! git fsck --strict; then echo "FAIL: fsck hello.git"; fail=1; else echo "OK: fsck hello.git (bare)"; fi

echo
if [ "$fail" -eq 0 ]; then
  echo "REPLAY PASSED: все разделы 1-11 выполнены, реальный git подтверждает результат."
else
  echo "REPLAY FAILED"
  exit 1
fi
