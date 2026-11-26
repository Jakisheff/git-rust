//! Revision resolution (^, ~N) and commit traversal for log.

use crate::error::{err, Error, Result};
use crate::id::ObjectId;
use crate::object::{CommitObject, Object};
use crate::odb::Odb;
use crate::refs;
use crate::repo::Repo;
use std::collections::{BinaryHeap, HashSet};

/// Resolve a revision string to an object id (no tag peeling).
/// Supports: refs, HEAD, hex (full/short), ^, ~N, ^{type}, rev:path.
pub fn resolve_rev(repo: &Repo, rev: &str) -> Result<ObjectId> {
    if let Some((base, path)) = rev.split_once(':') {
        if !base.is_empty() {
            let id = resolve_rev(repo, base)?;
            return resolve_path_in(repo, &id, path);
        }
    }
    let (base, suffix) = split_suffix(rev);
    let mut id = resolve_base(repo, base)?;
    apply_suffix(repo, &mut id, suffix)?;
    Ok(id)
}

/// Walk a path inside a tree-ish; empty path returns the tree itself.
fn resolve_path_in(repo: &Repo, id: &ObjectId, path: &str) -> Result<ObjectId> {
    let odb = repo.odb();
    let tree = match odb.read(id)? {
        crate::object::Object::Commit(c) => c.tree,
        crate::object::Object::Tag(t) => return resolve_path_in(repo, &t.object, path),
        crate::object::Object::Tree(_) => *id,
        other => {
            return err(format!(
                "cannot take a path of a {} object",
                other.kind().as_str()
            ))
        }
    };
    if path.is_empty() {
        return Ok(tree);
    }
    let mut cur = tree;
    for comp in path.split('/') {
        match odb.read(&cur)? {
            crate::object::Object::Tree(entries) => match entries
                .iter()
                .find(|e| e.name == comp.as_bytes())
            {
                Some(e) => cur = e.id,
                None => {
                    return crate::error::fatal(format!("path '{}' does not exist", path))
                }
            },
            _ => return crate::error::fatal(format!("'{}' is not a tree", comp)),
        }
    }
    Ok(cur)
}

/// Resolve a revision and peel tags down to the commit.
pub fn resolve_commit(repo: &Repo, rev: &str) -> Result<ObjectId> {
    let id = resolve_rev(repo, rev)?;
    crate::treebuild::peel_to_commit(&repo.odb(), &id)
}

fn split_suffix(rev: &str) -> (&str, &str) {
    match rev.find(|c| c == '^' || c == '~') {
        Some(i) => (&rev[..i], &rev[i..]),
        None => (rev, ""),
    }
}

fn apply_suffix(repo: &Repo, id: &mut ObjectId, suffix: &str) -> Result<()> {
    let mut s = suffix;
    while !s.is_empty() {
        if let Some(rest) = s.strip_prefix("^{") {
            let (type_name, rest2) = rest
                .split_once('}')
                .ok_or_else(|| Error::msg(format!("bad revision suffix: {}", suffix)))?;
            let odb = repo.odb();
            match type_name {
                "" | "commit" => *id = crate::treebuild::peel_to_commit(&odb, id)?,
                "tree" => {
                    let c = crate::treebuild::peel_to_commit(&odb, id)?;
                    *id = crate::treebuild::commit_tree(&odb, &c)?;
                }
                "blob" => match odb.read(id)? {
                    crate::object::Object::Blob(_) => {}
                    other => {
                        return err(format!(
                            "{} is a {}, not a blob",
                            id,
                            other.kind().as_str()
                        ))
                    }
                },
                other => return err(format!("unsupported peel type: ^{{{}}}", other)),
            }
            s = rest2;
        } else if let Some(rest) = s.strip_prefix('^') {
            let (n, rest2) = take_number(rest, 1);
            if n == 0 {
                // ^0: the commit itself
                s = rest2;
                continue;
            }
            *id = nth_parent(repo, *id, n)?;
            s = rest2;
        } else if let Some(rest) = s.strip_prefix('~') {
            let (n, rest2) = take_number(rest, 1);
            for _ in 0..n {
                *id = nth_parent(repo, *id, 1)?;
            }
            s = rest2;
        } else {
            return err(format!("bad revision suffix: {:?}", suffix));
        }
    }
    Ok(())
}

fn take_number(s: &str, default: usize) -> (usize, &str) {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        (default, s)
    } else {
        let n: usize = digits.parse().unwrap();
        (n, &s[digits.len()..])
    }
}

fn nth_parent(repo: &Repo, id: ObjectId, n: usize) -> Result<ObjectId> {
    match repo.odb().read(&id)? {
        Object::Commit(c) => c
            .parents
            .get(n - 1)
            .copied()
            .ok_or_else(|| Error::msg(format!("revision {} has no parent #{}", id, n))),
        other => err(format!(
            "expected commit but found {}",
            other.kind().as_str()
        )),
    }
}

fn resolve_base(repo: &Repo, base: &str) -> Result<ObjectId> {
    let gitdir = &repo.gitdir;
    if base == "HEAD" {
        return match refs::resolve_head(gitdir)? {
            Some(id) => Ok(id),
            None => match refs::head_target(gitdir)? {
                refs::Head::Branch(b) => crate::error::fatal(format!(
                    "your current branch '{}' does not have any commits yet",
                    b.trim_start_matches("refs/heads/")
                )),
                refs::Head::Detached(_) => {
                    crate::error::fatal("bad HEAD: detached with no commit")
                }
            },
        };
    }
    let candidates = [
        base.to_string(),
        format!("refs/{}", base),
        format!("refs/tags/{}", base),
        format!("refs/heads/{}", base),
        format!("refs/remotes/{}", base),
        format!("refs/remotes/{}/HEAD", base),
    ];
    for c in &candidates {
        if let Some(id) = refs::read_ref(gitdir, c)? {
            return Ok(id);
        }
    }
    if base.len() == 40 {
        if let Ok(id) = ObjectId::from_hex(base) {
            if repo.odb().exists(&id) {
                return Ok(id);
            }
        }
    }
    if base.len() >= 4 && base.bytes().all(|b| b.is_ascii_hexdigit()) {
        return repo.odb().resolve_prefix(base);
    }
    crate::error::fatal(format!(
        "ambiguous argument '{}': unknown revision or path not in the working tree",
        base
    ))
}

pub struct WalkedCommit {
    pub id: ObjectId,
    pub commit: CommitObject,
}

struct QItem {
    time: i64,
    seq: u64,
    id: ObjectId,
}

impl PartialEq for QItem {
    fn eq(&self, other: &Self) -> bool {
        self.time == other.time && self.seq == other.seq
    }
}
impl Eq for QItem {}
impl PartialOrd for QItem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for QItem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Max-heap by committer time; ties broken by insertion order (older first
        // out, matching git's "newest first, FIFO for equal times").
        self.time
            .cmp(&other.time)
            .then(other.seq.cmp(&self.seq))
    }
}

/// Commits reachable from `starts`, newest committer date first.
pub fn rev_walk(
    odb: &Odb,
    starts: &[ObjectId],
    limit: Option<usize>,
) -> Result<Vec<WalkedCommit>> {
    let mut visited: HashSet<ObjectId> = HashSet::new();
    let mut heap: BinaryHeap<QItem> = BinaryHeap::new();
    let mut seq = 0u64;
    for &s in starts {
        if let Object::Commit(c) = odb.read(&s)? {
            if visited.insert(s) {
                heap.push(QItem {
                    time: c.committer.time,
                    seq,
                    id: s,
                });
                seq += 1;
            }
        }
    }
    let mut out = Vec::new();
    while let Some(item) = heap.pop() {
        let commit = match odb.read(&item.id)? {
            Object::Commit(c) => c,
            _ => continue,
        };
        for p in &commit.parents {
            if visited.insert(*p) {
                if let Object::Commit(pc) = odb.read(p)? {
                    heap.push(QItem {
                        time: pc.committer.time,
                        seq,
                        id: *p,
                    });
                    seq += 1;
                }
            }
        }
        out.push(WalkedCommit {
            id: item.id,
            commit,
        });
        if let Some(l) = limit {
            if out.len() >= l {
                break;
            }
        }
    }
    Ok(out)
}

/// Is `ancestor` reachable from `from` (inclusive)?
pub fn is_ancestor(odb: &Odb, ancestor: &ObjectId, from: &ObjectId) -> Result<bool> {
    let walked = rev_walk(odb, &[*from], None)?;
    Ok(walked.iter().any(|w| &w.id == ancestor))
}

/// Best common ancestor of two commits (first hit walking b's history).
pub fn merge_base(odb: &Odb, a: &ObjectId, b: &ObjectId) -> Result<Option<ObjectId>> {
    let a_ancestors: HashSet<ObjectId> = rev_walk(odb, &[*a], None)?
        .into_iter()
        .map(|w| w.id)
        .collect();
    let b_walk = rev_walk(odb, &[*b], None)?;
    for w in &b_walk {
        if a_ancestors.contains(&w.id) && &w.id != b {
            // The first commit of b's walk (date order) that is also in a.
            if &w.id == a {
                return Ok(Some(*a));
            }
            return Ok(Some(w.id));
        }
    }
    Ok(None)
}

/// Map of commit id -> decoration labels (like git log --decorate).
pub fn decorations(repo: &Repo) -> Result<std::collections::HashMap<ObjectId, Vec<String>>> {
    let mut map: std::collections::HashMap<ObjectId, Vec<String>> = std::collections::HashMap::new();
    let gitdir = &repo.gitdir;

    let mut push = |id: ObjectId, label: String| {
        map.entry(id).or_default().push(label);
    };

    // Heads first so "HEAD -> branch" comes first; tags then remotes after.
    let heads = refs::list_refs(gitdir, "refs/heads")?;
    let current = refs::current_branch(gitdir)?;
    let head_id = refs::resolve_head(gitdir)?;
    if let (Some(cur), Some(hid)) = (&current, &head_id) {
        push(*hid, format!("HEAD -> {}", cur));
    } else if let Some(hid) = &head_id {
        push(*hid, "HEAD".to_string());
    }
    for (name, id) in &heads {
        let short = name.trim_start_matches("refs/heads/");
        if Some(short) == current.as_deref() {
            continue; // already labeled as HEAD -> branch
        }
        push(*id, short.to_string());
    }
    for (name, id) in refs::list_refs(gitdir, "refs/tags")? {
        // peel annotated tags for the commit decoration
        if let Ok(peeled) = crate::treebuild::peel_to_commit(&repo.odb(), &id) {
            push(peeled, format!("tag: {}", name.trim_start_matches("refs/tags/")));
        }
    }
    for (name, id) in refs::list_refs(gitdir, "refs/remotes")? {
        push(id, name.trim_start_matches("refs/remotes/").to_string());
    }
    Ok(map)
}

/// Starting points for log: explicit revs, or HEAD + all refs with --all.
pub fn log_starts(repo: &Repo, revs: &[String], all: bool) -> Result<Vec<ObjectId>> {
    let mut starts: Vec<ObjectId> = Vec::new();
    if !revs.is_empty() {
        for r in revs {
            starts.push(crate::walk::resolve_commit(repo, r)?);
        }
        return Ok(starts);
    }
    if all {
        let gitdir = &repo.gitdir;
        for (_, id) in refs::list_refs(gitdir, "refs")? {
            if let Ok(c) = crate::treebuild::peel_to_commit(&repo.odb(), &id) {
                if !starts.contains(&c) {
                    starts.push(c);
                }
            }
        }
    }
    if let Some(h) = refs::resolve_head(&repo.gitdir)? {
        if let Ok(c) = crate::treebuild::peel_to_commit(&repo.odb(), &h) {
            if !starts.contains(&c) {
                starts.insert(0, c);
            }
        }
    }
    Ok(starts)
}
