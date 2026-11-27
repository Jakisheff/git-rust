#!/usr/bin/env python3
"""Дельта-гейт: выборка сценариев, покрывающих изменённые строки mgit.

Вход: diff (git diff -U0) текущих правок. Выход: файл с id сценариев,
чьё покрытие пересекается с изменёнными строками. Использование:

    harness run --ids harness/coverage/delta-ids.txt --label delta

Контрольные правки для валидации гейта (одна из них мутант):
    python3 harness/coverage/delta.py            # без аргументов = HEAD
    python3 harness/coverage/delta.py <commit>
"""
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
MAP = ROOT / "harness/coverage/line-map.json"
OUT = ROOT / "harness/coverage/delta-ids.txt"


def changed_lines(revspec):
    diff = subprocess.run(
        ["git", "diff", "-U0", revspec, "--", "src/"],
        cwd=ROOT, capture_output=True, text=True,
    ).stdout
    per_file = {}
    file = None
    for line in diff.split("\n"):
        if line.startswith("+++ b/"):
            file = line[6:]
        elif line.startswith("@@"):
            m = re.search(r"\-(\d+)(?:,(\d+))?", line)
            if not m:
                continue
            start = int(m.group(1))
            count = int(m.group(2) or "1")
            per_file.setdefault(file, set()).update(range(start, start + count))
    return per_file


def main():
    revspec = sys.argv[1] if len(sys.argv) > 1 else "HEAD"
    per_file = changed_lines(revspec)
    if not per_file:
        print("изменённых строк в src/ нет")
        OUT.write_text("")
        return
    line_map = json.loads(MAP.read_text())
    selected = []
    for sid, files in sorted(line_map.items()):
        for file, lines in files.items():
            changed = per_file.get(file)
            if changed and set(lines) & changed:
                selected.append(sid)
                break
    OUT.write_text("\n".join(selected) + "\n")
    print(f"изменено {sum(len(v) for v in per_file.values())} строк в {len(per_file)} файлах")
    print(f"выбрано {len(selected)} сценариев из {len(line_map)} -> {OUT}")
    total = len(line_map)
    print(f"доля: {len(selected)/total*100:.1f}% корпуса")


if __name__ == "__main__":
    main()
