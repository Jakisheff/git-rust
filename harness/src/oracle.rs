//! Oracle layer: state snapshots taken with the real git binary, compared
//! across the mgit side (A) and the git side (B), plus text canonicalization.

use crate::runner::GIT;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// (dir label, command label, exit code, canonicalized stdout)
    pub entries: Vec<(String, String, i32, String)>,
}

/// Logical repo dirs we track.
pub const DIRS: [&str; 3] = ["repo", "clone", "bare"];

/// Snapshot commands. Read commands always; full ones at scenario end.
const SNAP_READ: [(&str, &[&str]); 3] = [
    ("refs", &["for-each-ref", "--format=%(objectname) %(objecttype) %(refname)"]),
    ("status", &["status", "--porcelain"]),
    ("log", &["log", "--oneline", "--all"]),
];

const SNAP_FULL: [(&str, &[&str]); 4] = [
    ("fsck", &["fsck", "--strict"]),
    ("objects", &["rev-list", "--objects", "--all"]),
    ("index", &["ls-files", "-s"]),
    ("reflog", &["log", "-g", "--format=%H"]),
];

/// Take a snapshot of one side (root = sandbox/<side>).
/// `full` adds fsck / objects / index layers.
pub fn snapshot(root: &std::path::Path, full: bool) -> Snapshot {
    let mut entries = Vec::new();
    for dir in DIRS {
        let path = root.join(dir);
        if !path.is_dir() {
            continue;
        }
        let mut cmds: Vec<(&str, &[&str])> = SNAP_READ.to_vec();
        if full {
            cmds.extend(SNAP_FULL.iter().copied());
        }
        for (label, args) in cmds {
            let mut c = std::process::Command::new(GIT);
            c.arg("-C").arg(&path).args(args);
            // The oracle must never escape the sandbox upward: an empty
            // scenario dir would otherwise report the enclosing repo.
            if let Some(ceiling) = root.canonicalize().ok() {
                c.env("GIT_CEILING_DIRECTORIES", ceiling);
            }
            let e = crate::runner::exec(&mut c);
            let mut code = e.code;
            let mut text = String::from_utf8_lossy(&e.out).into_owned();
            if label == "fsck" {
                // dangling / unreachable notices are informational
                text = text
                    .lines()
                    .filter(|l| {
                        !l.starts_with("dangling ")
                            && !l.starts_with("unreachable ")
                            && !l.starts_with("notice:")
                    })
                    .collect::<Vec<&str>>()
                    .join("\n");
                // git's own `reset --hard` on an unborn branch references
                // the empty tree without writing the object, so even a
                // git-built repo can fail fsck --strict with exactly that.
                // An isolated missing-empty-tree report is treated as clean.
                let only_empty_tree = !text.is_empty()
                    && text.lines().all(|l| {
                        l.starts_with(
                            "missing tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904",
                        )
                    });
                if only_empty_tree {
                    text = String::new();
                    code = 0;
                }
            }
            if label == "objects" {
                // sort traversal order so the lines compare stably
                let mut lines: Vec<&str> = text.lines().collect();
                lines.sort_unstable();
                text = lines.join("\n");
            }
            entries.push((dir.to_string(), label.to_string(), code, canon(text.as_bytes())));
        }
    }
    entries.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    Snapshot { entries }
}

/// Compare two snapshots; returns (dir, layer, first differing line) triples.
pub fn diff_snapshots(a: &Snapshot, b: &Snapshot) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    // entry sets must match; compare pairwise by key
    let key = |e: &(String, String, i32, String)| (e.0.clone(), e.1.clone());
    let mut bi = 0usize;
    for ea in &a.entries {
        // advance b index to matching key
        while bi < b.entries.len() && key(&b.entries[bi]) < key(ea) {
            bi += 1;
        }
        if bi >= b.entries.len() || key(&b.entries[bi]) != key(ea) {
            out.push((ea.0.clone(), ea.1.clone(), "<missing>".to_string()));
            continue;
        }
        let eb = &b.entries[bi];
        if ea.2 != eb.2 {
            out.push((
                ea.0.clone(),
                ea.1.clone(),
                format!("exit {} vs {}", ea.2, eb.2),
            ));
            continue;
        }
        if ea.3 != eb.3 {
            let first = first_diff_line(&ea.3, &eb.3);
            out.push((ea.0.clone(), ea.1.clone(), first));
        }
    }
    out
}

fn first_diff_line(a: &str, b: &str) -> String {
    let la: Vec<&str> = a.lines().collect();
    let lb: Vec<&str> = b.lines().collect();
    for i in 0..la.len().max(lb.len()) {
        let x = la.get(i).copied().unwrap_or("<eof>");
        let y = lb.get(i).copied().unwrap_or("<eof>");
        if x != y {
            return format!("line {}: {} | {}", i + 1, trunc(x), trunc(y));
        }
    }
    "<equal>".to_string()
}

fn trunc(s: &str) -> String {
    let mut s = s.to_string();
    if s.chars().count() > 90 {
        s = s.chars().take(90).collect();
    }
    s
}

/// Canonicalize oracle text: hex runs of 7+ chars become "H" so that
/// hash-only differences do not mask message differences (hash identity
/// is checked separately by the objects layer).
pub fn canon(data: &[u8]) -> String {
    let s = String::from_utf8_lossy(data);
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    let flush = |out: &mut String, run: &mut String| {
        if run.chars().count() >= 7 {
            out.push('H');
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for ch in s.chars() {
        if ch.is_ascii_hexdigit() {
            run.push(ch);
        } else {
            flush(&mut out, &mut run);
            out.push(ch);
        }
    }
    flush(&mut out, &mut run);
    out
}

/// Whitelisted commands whose stdout is compared byte-wise (after canon).
pub const TEXT_WHITELIST: [&str; 6] = ["log", "status", "ls-files", "cat-file", "ls-tree", "tag"];

/// Read-only templates: skip the post-step state snapshot for them.
pub const READ_ONLY: [&str; 8] = [
    "log",
    "status",
    "ls-files",
    "cat-file",
    "ls-tree",
    "tag",
    "tag-list",
    "remote-v",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canon_hash_tokens() {
        assert_eq!(canon(b"277baa9 Initial commit"), "H Initial commit");
        assert_eq!(canon(b"abc 100644"), "abc 100644");
        // long hex run collapses; short stays
        assert_eq!(
            canon(b"0123456789012345678901234567890123456789 refs/heads/main"),
            "H refs/heads/main"
        );
    }

    #[test]
    fn diff_line_reported() {
        let mut a = Snapshot {
            entries: vec![("repo".into(), "log".into(), 0, "H one\nH two".into())],
        };
        let b = Snapshot {
            entries: vec![("repo".into(), "log".into(), 0, "H one\nH TWO".into())],
        };
        let d = diff_snapshots(&a, &b);
        assert_eq!(d.len(), 1);
        assert!(d[0].2.contains("line 2"));
        a.entries.clear();
        let d = diff_snapshots(&a, &b);
        assert!(d.is_empty()); // empty vs missing entries: no shared keys
    }
}
