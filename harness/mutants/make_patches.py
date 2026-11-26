#!/usr/bin/env python3
"""Generate mgit mutant patches (verifier-of-the-verifier).

For each mutant: apply a small source edit, capture `git diff` as a patch,
then revert the source. Patches land in harness/mutants/patches/.
No builds happen here; the harness keeps using the last built binary.
"""
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
PATCHES = ROOT / "harness" / "mutants" / "patches"
PATCHES.mkdir(parents=True, exist_ok=True)

# (id, file, [(old, new), ...] replacements)
MUTANTS = [
    ("m01-tree-sort", "src/object.rs", [
        ("k.push(b'/');", "k.push(b'!');"),
    ]),
    # discriminator: linear writes lib.txt (file) next to lib/ (dir)
    ("m02-index-padding", "src/index.rs", [
        ("while (out.len() - entry_start) % 8 != 0 {", "while (out.len() - entry_start) % 9 != 0 {"),
    ]),
    ("m03-index-checksum", "src/index.rs", [
        ("let digest = Sha1::digest(&out);", "let digest = Sha1::digest(&out[..out.len() / 2]);"),
    ]),
    ("m04-delta-varint", "src/pack.rs", [
        ("        v |= ((b & 0x7f) as u64) << shift;\n        shift += 7;",
         "        v |= ((b & 0x7f) as u64) << shift;\n        shift += 8;"),
    ]),
    ("m05-ofs-delta-base", "src/pack.rs", [
        ("let base_off = offset - base_rel;", "let base_off = offset - base_rel - 1;"),
    ]),
    ("m06-commit-newline", "src/commands/history.rs", [
        ("            if !m.ends_with('\\n') {\n                m.push('\\n');\n            }",
         "            if !m.ends_with('\\n') {\n                m.push(' ');\n            }"),
    ]),
    ("m07-signature-tz", "src/dates.rs", [
        ('format!("{}{:02}{:02}", sign, a / 60, a % 60)',
         'format!("{}{:02}{:02}", sign, a / 60, a % 60 + 1)'),
    ]),
    ("m08-reflog-head-mirror", "src/refs.rs", [
        ("    if let Ok(Head::Branch(h)) = head_target(gitdir) {\n        if h == name {",
         "    if let Ok(Head::Branch(h)) = head_target(gitdir) {\n        if false {"),
    ]),
    ("m09-tag-points-to-parent", "src/commands/history.rs", [
        ("    let id = walk::resolve_rev(&repo, &rev)?;\n    let refname = format!(\"refs/tags/{}\", name);",
         "    let id = walk::resolve_rev(&repo, &rev)?;\n    let id = match repo.odb().read(&id) {\n        Ok(crate::object::Object::Commit(ref c)) if !c.parents.is_empty() => c.parents[0],\n        _ => id,\n    };\n    let refname = format!(\"refs/tags/{}\", name);"),
    ]),
    ("m10-ref-resolution-order", "src/walk.rs", [
        ('        format!("refs/tags/{}", base),\n        format!("refs/heads/{}", base),',
         '        format!("refs/heads/{}", base),\n        format!("refs/tags/{}", base),'),
    ]),
    ("m11-untracked-gitdir", "src/worktree.rs", [
        ('        if name == ".git" {\n            continue;\n        }\n        let p = e.path();',
         '        if name == ".never-git" {\n            continue;\n        }\n        let p = e.path();'),
    ]),
    ("m12-checkout-exec-bit", "src/worktree.rs", [
        ("let perms = if mode == MODE_EXECUTABLE { 0o755 } else { 0o644 };",
         "let perms = 0o644;"),
    ]),
    ("m13-lstree-mode-format", "src/commands/plumbing.rs", [
        ('                    println!(\n                        "{:06o} {} {}\\t{}",\n                        e.mode,\n                        kind,',
         '                    println!(\n                        "{:o} {} {}\\t{}",\n                        e.mode,\n                        kind,'),
    ]),
    ("m14-catfile-tree-sep", "src/commands/plumbing.rs", [
        ('println!("{:06o} {} {}\\t{}", e.mode, kind, e.id, String::from_utf8_lossy(&e.name));',
         'println!("{:06o} {} {}|{}", e.mode, kind, e.id, String::from_utf8_lossy(&e.name));'),
    ]),
    ("m15-since-off-by-hour", "src/dates.rs", [
        ("- local_tz_minutes as i64 * 60)", "- local_tz_minutes as i64 * 60 - 3600)"),
    ]),
    ("m16-walk-order-reversed", "src/walk.rs", [
        ("        self.time\n            .cmp(&other.time)\n            .then(other.seq.cmp(&self.seq))",
         "        other.time\n            .cmp(&self.time)\n            .then(other.seq.cmp(&self.seq))"),
    ]),
    ("m17-gc-prunes-reachable", "src/commands/plumbing.rs", [
        ("        if !live.contains(&id) {", "        if true {"),
    ]),
    ("m18-merge-base-none", "src/walk.rs", [
        ("pub fn merge_base(odb: &Odb, a: &ObjectId, b: &ObjectId) -> Result<Option<ObjectId>> {\n    let a_ancestors",
         "pub fn merge_base(odb: &Odb, a: &ObjectId, b: &ObjectId) -> Result<Option<ObjectId>> {\n    return Ok(None);\n    #[allow(unreachable_code)]\n    let a_ancestors"),
    ]),
    ("m19-is-ancestor-false", "src/walk.rs", [
        ("    Ok(walked.iter().any(|w| &w.id == ancestor))", "    Ok(false)"),
    ]),
    ("m20-checkout-keeps-deleted", "src/worktree.rs", [
        ("        if !target_paths.contains(&e.path) {", "        if false {"),
    ]),
    ("m21-tree-exec-mode", "src/treebuild.rs", [
        ("            Node::File { mode, id } => entries.push(TreeEntry {\n                mode: *mode,",
         "            Node::File { mode, id } => entries.push(TreeEntry {\n                mode: crate::index::MODE_REGULAR,"),
    ]),
]


def sh(*cmd, cwd=ROOT):
    return subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)


def main():
    ok = True
    for mid, path, edits in MUTANTS:
        src = ROOT / path
        original = src.read_text()
        changed = original
        for old, new in edits:
            if changed.count(old) != 1:
                print(f"FAIL {mid}: pattern appears {changed.count(old)} times in {path}")
                ok = False
                break
            changed = changed.replace(old, new)
        else:
            src.write_text(changed)
            diff = sh("git", "diff", "--", path).stdout
            src.write_text(original)
            if not diff.strip():
                print(f"FAIL {mid}: empty diff")
                ok = False
                continue
            out = PATCHES / f"{mid}.patch"
            out.write_text(diff)
            print(f"ok   {mid}: {len(diff.splitlines())} diff lines")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
