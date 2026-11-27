#!/usr/bin/env python3
"""Translate a subset of git's own t/*.t tests into harness scenarios.

Selection is conservative: a test block is translated only when every
git invocation uses commands and flags mgit implements, no `cd`, no
shell variables, no subshells. Assertion helpers (test_cmp, test_tick...)
are dropped: the differential oracle re-derives the outcomes by running
both binaries and comparing state.
"""
import re
import shlex
import sys
from pathlib import Path

UPSTREAM = Path("/Users/amir/Downloads/git-upstream")
OUT = Path(__file__).resolve().parent.parent / "corpus" / "t-suite.jsonl"

SUPPORTED_COMMANDS = {
    "init": {"-b", "--bare"},
    "add": set(),
    "commit": {"-m", "--amend", "-m="},
    "log": {"--oneline", "--all", "--graph", "--since", "--pretty", "--date", "-n", "--decorate"},
    "status": {"--porcelain"},
    "branch": {"-m", "-d"},
    "tag": {"-d"},
    "checkout": {"-b", "--", "--ours", "--theirs", "-f"},
    "reset": {"--hard", "--soft", "--"},
    "revert": set(),
    "merge": {"-m", "--no-ff"},
    "rebase": {"--continue"},
    "mv": set(),
    "rm": {"-f"},
    "diff": set(),
    "reflog": {"--expire"},
    "gc": {"--prune"},
    "clone": {"--bare"},
    "remote": {"-v", "add", "remove"},
    "fetch": set(),
    "push": {"-f", "--force"},
    "pull": set(),
    "hash-object": {"-w"},
    "cat-file": {"-t", "-p"},
    "ls-tree": {"-r"},
    "ls-files": set(),
    "config": set(),
}

ASSERT_HELPERS = re.compile(
    r"^(test_cmp|test_tick|test_line_count|test_must_fail|test_might_fail|"
    r"test_when_finished|test_path_is_file|test_path_is_dir|test_path_is_missing|"
    r"test_cmp_rev|test_commit|test_seq|test_write_lines|test_ln_s|"
    r"test_untracked_files|test_grep)\b"
)


def strip_comments(line: str) -> str:
    out = []
    for part in line.split("#"):
        out.append(part)
        break
    return out[0].strip() if out else ""


def parse_flags(tokens):
    flags = set()
    for t in tokens:
        if t.startswith("--"):
            flags.add(t.split("=")[0])
        elif re.fullmatch(r"-\w+", t):
            flags.add(t)
    return flags


def try_translate_line(line: str):
    """Return a scenario step dict, or ('drop', reason) or None if unusable."""
    line = line.strip()
    if not line or line.startswith("#"):
        return ("keep", None)
    if line in ("&&", "||", ";"):
        return ("keep", None)
    # variable / subshell / heredocs: unusable
    if "$" in line or "`" in line or "(" in line or ")" in line or "|" in line or "<" in line and ">" not in line:
        return ("drop", "shell-exotic")
    if line.startswith("cd "):
        return ("drop", "cd")
    # strip shell redirections from any command line (output files are
    # assertion artifacts; the oracle re-derives outputs itself)
    line = re.sub(r"\s*\d*>>?\s*\S+\s*$", "", line)
    # echo/printf redirection
    m = re.fullmatch(r"(?:echo|printf) ('[^']*'|\"[^\"]*\"|\S+) (\S+)", line)
    if m:
        content = m.group(1).strip("'\"")
        path = m.group(2)
        if path in (">", ">>"):
            return ("drop", "redirect-without-file")
    m = re.fullmatch(r"(?:echo|printf) ('[^']*'|\"[^\"]*\"|\S+)( >> | > )(\S+)", line)
    if m:
        content = m.group(1).strip("'\"")
        path = m.group(3)
        if "$" in path:
            return ("drop", "var-path")
        if path.startswith("/") or ".." in path:
            return ("drop", "path")
        if m.group(2).strip() == ">":
            return (
                "step",
                {
                    "Fs": {
                        "op": {"Write": {"path": path, "content": content + "\n"}},
                        "cwd": "repo",
                    }
                },
            )
        return (
            "step",
            {"Fs": {"op": {"Append": {"path": path, "line": content}}, "cwd": "repo"}},
        )
    m = re.fullmatch(r"mkdir (?:-p )?(\S+)", line)
    if m and "$" not in m.group(1) and ".." not in m.group(1):
        return ("step", {"Fs": {"op": {"Mkdir": {"path": m.group(1)}}, "cwd": "repo"}})
    if re.fullmatch(r"rm -f? \S+", line) or line.startswith("rm "):
        return ("drop", "rm-shell")
    if ASSERT_HELPERS.match(line):
        # strip the helper, keep an embedded git command if any
        m = re.search(r"(?:test_must_fail|test_might_fail) (git .*)", line)
        if m:
            line = m.group(1)
        else:
            return ("keep", None)
    m = re.fullmatch(r"git (.*)", line)
    if not m:
        return ("drop", "unknown-cmd")
    # shell-aware tokenization: quoted strings become single argv entries
    try:
        tokens = shlex.split(m.group(1))
    except ValueError:
        return ("drop", "shlex")
    if not tokens:
        return ("keep", None)
    cwd = "repo"
    # git -C <dir> <cmd>: subdir execution
    if tokens[0] == "-C":
        if len(tokens) < 2:
            return ("drop", "-C without dir")
        d = tokens[1]
        if "$" in d or d.startswith("/") or ".." in d:
            return ("drop", "bad -C dir")
        cwd = "repo" if d == "." else ("repo/" + d.strip("./"))
        tokens = tokens[2:]
        if not tokens:
            return ("drop", "-C without command")
    cmd, rest = tokens[0], tokens[1:]
    if cmd not in SUPPORTED_COMMANDS:
        return ("drop", "unsupported " + cmd)
    flags = parse_flags(rest)
    unknown = flags - SUPPORTED_COMMANDS[cmd]
    if unknown:
        return ("drop", "flag " + " ".join(unknown))
    argv = [cmd] + rest
    return ("step", {"Cmd": {"argv": argv, "cwd": cwd, "template": "t-" + cmd, "side": "Both"}})


def read_sq(text: str, i: int):
    """Read a single-quoted shell string; handles the '\'' escape."""
    i += 1
    out = []
    while i < len(text):
        if text[i] == "'":
            if text[i : i + 4] == "'\\''":
                out.append("'")
                i += 4
                continue
            return "".join(out), i + 1
        out.append(text[i])
        i += 1
    return None, i


def extract_blocks(text: str):
    """Yield (name, [lines]) for test_expect blocks, both quoting styles."""
    for m in re.finditer(r"test_expect_(?:success|failure)\s+", text):
        i = m.end()
        m2 = re.match(r"[A-Z][A-Z_]*\s+", text[i:])
        if m2:
            i += m2.end()
        if i >= len(text) or text[i] != "'":
            continue
        name, i = read_sq(text, i)
        if name is None:
            continue
        while i < len(text) and text[i] in " \t\n\r":
            i += 1
        if i < len(text) and text[i] == "'":
            body, i = read_sq(text, i)
            if body is None:
                continue
            lines = [strip_comments(l) for l in body.split("\n")]
            yield name, [l for l in lines if l]
        elif i < len(text) and text[i] == "{":
            depth = 1
            j = i + 1
            while j < len(text) and depth > 0:
                if text[j] == "{":
                    depth += 1
                elif text[j] == "}":
                    depth -= 1
                j += 1
            body = text[i + 1 : j - 1]
            lines = [strip_comments(l) for l in body.split("\n")]
            yield name, [l for l in lines if l]


def main():
    scenarios = []
    skipped_by_reason = {}
    files = sorted((UPSTREAM / "t").glob("t[0-9]*.sh"))
    for f in files:
        text = f.read_text(errors="replace")
        for name, lines in extract_blocks(text):
            steps = []
            usable = True
            has_git = False
            for line in lines:
                # split && chains
                for piece in re.split(r"\s*&&\s*", line):
                    piece = piece.strip()
                    if not piece:
                        continue
                    r = try_translate_line(piece)
                    if r is None:
                        continue
                    kind = r[0]
                    if kind == "drop":
                        usable = False
                        reason = r[1]
                        skipped_by_reason[reason] = skipped_by_reason.get(reason, 0) + 1
                        break
                    if kind == "step":
                        steps.append(r[1])
                        if "Cmd" in r[1] and r[1]["Cmd"]["argv"][0] != "init":
                            has_git = True
                if not usable:
                    break
            if usable and has_git and len(steps) >= 2:
                # t/ blocks assume the framework already created a repo
                steps.insert(
                    0,
                    {"Cmd": {"argv": ["init", "-b", "main"], "cwd": "repo", "template": "t-init", "side": "Both"}},
                )
                scenarios.append(
                    {
                        "id": f"t{len(scenarios):05d}",
                        "seed": 500000 + len(scenarios),
                        "class": "t-suite",
                        "steps": steps,
                    }
                )
    OUT.parent.mkdir(parents=True, exist_ok=True)
    with open(OUT, "w") as f:
        for s in scenarios:
            f.write(__import__("json").dumps(s) + "\n")
    print(f"translated {len(scenarios)} scenarios -> {OUT}")
    for k, v in sorted(skipped_by_reason.items(), key=lambda kv: -kv[1])[:12]:
        print(f"  dropped: {v:6}x {k}")


if __name__ == "__main__":
    main()
