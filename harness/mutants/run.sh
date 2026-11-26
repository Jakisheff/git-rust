#!/usr/bin/env bash
# Мутационная проверка оракула (verifier of the verifier).
# Каждый патч ломает mgit по-своему; harness обязан найти расхождение.
# Выживший мутант = дыра в оракулах, чинится раньше всего остального.
#
# Запуск: bash harness/mutants/run.sh
# Важно: не запускать параллельно с другими harness run (общий binary).

set -uo pipefail
cd "$(dirname "$0")/../.."

HARNESS=target/debug/harness
CORPUS=${CORPUS:-harness/corpus/corpus.jsonl}
OUT=harness/runs/mutants
LIMIT=${LIMIT:-80}
JOBS=${JOBS:-8}
mkdir -p "$OUT"

# mutant prefix -> classes (bash 3.2 compatible)
classes_for() {
  case "$1" in
    m04|m05) echo "packed" ;;
    m10|m18) echo "branches" ;;
    m17) echo "gcreflog" ;;
    *) echo "linear" ;;
  esac
}

killed=0
total=0
survivors=""
report="$OUT/report.txt"
: > "$report"

for patch in harness/mutants/patches/*.patch; do
  name=$(basename "$patch" .patch)
  short=${name%%-*}
  classes=$(classes_for "$short")
  total=$((total + 1))
  if ! git apply "$patch" 2>/dev/null; then
    echo "SKIP   $name: patch does not apply" | tee -a "$report"
    continue
  fi
  if ! cargo build -q -p mgit 2>/dev/null; then
    echo "INVALID $name: does not compile" | tee -a "$report"
    git checkout -- src/ 2>/dev/null
    continue
  fi
  "$HARNESS" run \
    --corpus "$CORPUS" \
    --classes "$classes" \
    --limit "$LIMIT" \
    --label "mut-$short" \
    --jobs "$JOBS" \
    > "$OUT/$name.log" 2>&1
  divs=$(python3 -c "
import json
try:
    s = json.load(open('harness/runs/mut-$short-summary.json'))
    print(s['divergences'])
except Exception:
    print(0)
")
  if [ "${divs:-0}" -gt 0 ]; then
    killed=$((killed + 1))
    echo "KILLED   $name: $divs divergences" | tee -a "$report"
  else
    survivors="$survivors $name"
    echo "SURVIVED $name: oracle did not catch it" | tee -a "$report"
  fi
  git checkout -- src/ 2>/dev/null
done

# restore the clean binary
cargo build -q -p mgit 2>/dev/null || true

echo | tee -a "$report"
echo "kill-rate: $killed/$total" | tee -a "$report"
if [ "$killed" -ne "$total" ]; then
  echo "survivors:${survivors}" | tee -a "$report"
  exit 1
fi
echo "ALL MUTANTS KILLED" | tee -a "$report"
