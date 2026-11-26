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

declare -A CLASSES=(
  [m01-tree-sort]="linear"
  [m02-index-padding]="linear"
  [m03-index-checksum]="linear"
  [m04-delta-varint]="packed"
  [m05-ofs-delta-base]="packed"
  [m06-commit-newline]="linear"
  [m07-signature-tz]="linear"
  [m08-reflog-head-mirror]="linear"
  [m09-tag-extra-newline]="linear"
  [m10-ref-resolution-order]="branches"
  [m11-untracked-gitdir]="linear"
  [m12-checkout-exec-bit]="linear"
  [m13-lstree-mode-format]="linear"
  [m14-catfile-tree-sep]="linear"
  [m15-since-off-by-hour]="linear"
  [m16-walk-order-reversed]="linear"
  [m17-gc-prunes-reachable]="gcreflog"
  [m18-merge-base-none]="branches"
  [m19-is-ancestor-false]="linear"
  [m20-checkout-keeps-deleted]="linear"
  [m21-tree-exec-mode]="linear"
)

killed=0
total=0
survivors=()
report="$OUT/report.txt"
: > "$report"

for patch in harness/mutants/patches/*.patch; do
  name=$(basename "$patch" .patch)
  classes=${CLASSES[$name]:-linear}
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
    --label "mut-$name" \
    --jobs "$JOBS" \
    > "$OUT/$name.log" 2>&1
  divs=$(python3 -c "
import json
s = json.load(open('harness/runs/mut-$name-summary.json'))
print(s['divergences'])
" 2>/dev/null || echo 0)
  if [ "${divs:-0}" -gt 0 ]; then
    killed=$((killed + 1))
    echo "KILLED $name: $divs divergences" | tee -a "$report"
  else
    survivors+=("$name")
    echo "SURVIVED $name: oracle did not catch it" | tee -a "$report"
  fi
  git checkout -- src/ 2>/dev/null
done

# restore the clean binary
cargo build -q -p mgit 2>/dev/null || true

echo | tee -a "$report"
echo "kill-rate: $killed/$total" | tee -a "$report"
if [ "$killed" -ne "$total" ]; then
  echo "survivors: ${survivors[*]}" | tee -a "$report"
  exit 1
fi
echo "ALL MUTANTS KILLED" | tee -a "$report"
