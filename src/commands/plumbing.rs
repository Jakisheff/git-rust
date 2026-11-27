//! Plumbing commands: init, hash-object, cat-file, ls-tree, ls-files, gc.

use crate::cli;
use crate::error::{err, Result};
use crate::id::ObjectId;
use crate::object::{Object, ObjectKind};
use crate::odb::Odb;
use crate::repo::Repo;
use crate::treebuild;
use crate::walk;
use std::io::Write;

pub fn init(args: &[String]) -> Result<i32> {
    let bare = cli::has_flag(args, "--bare");
    let branch = cli::flag_value(args, "-b").unwrap_or_else(|| "main".to_string());
    let dir = cli::positionals(args, &["-b"])
        .into_iter()
        .next()
        .unwrap_or_else(|| ".".to_string());
    let repo = Repo::init(std::path::Path::new(&dir), bare, &branch)?;
    println!("Initialized empty Git repository in {}", repo.gitdir.display());
    Ok(0)
}

pub fn hash_object(args: &[String]) -> Result<i32> {
    let write = cli::has_flag(args, "-w");
    let paths = cli::positionals(args, &[]);
    if paths.is_empty() {
        return err("hash-object: a file is required");
    }
    let repo = if write { Some(Repo::discover()?) } else { None };
    for p in &paths {
        let data = std::fs::read(p)?;
        let id = crate::odb::hash_data(ObjectKind::Blob, &data);
        if let Some(r) = &repo {
            r.odb().write(&Object::Blob(data))?;
        }
        println!("{}", id);
    }
    Ok(0)
}

pub fn cat_file(args: &[String]) -> Result<i32> {
    let revs = cli::positionals(args, &[]);
    // old syntax: mgit cat-file <type> <object>
    let (mode, rev) = if let Some(first) = revs.first() {
        match first.as_str() {
            "blob" | "tree" | "commit" | "tag" => {
                let r = revs.get(1).cloned().unwrap_or_default();
                ("p", r)
            }
            _ => {
                let mode = if cli::has_flag(args, "-t") {
                    "t"
                } else if cli::has_flag(args, "-p") {
                    "p"
                } else {
                    return err("cat-file: -t or -p is required");
                };
                (mode, first.clone())
            }
        }
    } else {
        let mode = if cli::has_flag(args, "-t") {
            "t"
        } else if cli::has_flag(args, "-p") {
            "p"
        } else {
            return err("cat-file: -t or -p is required");
        };
        let _ = mode;
        return err("cat-file: an object is required");
    };
    let rev = if rev.is_empty() {
        return err("cat-file: an object is required");
    } else {
        rev
    };
    let repo = Repo::discover()?;
    let id = walk::resolve_rev(&repo, &rev)?;
    let obj = repo.odb().read(&id)?;
    match mode {
        "t" => {
            println!("{}", obj.kind().as_str());
        }
        "p" => match &obj {
            Object::Blob(d) => {
                std::io::stdout().write_all(d)?;
            }
            Object::Tree(entries) => {
                for e in treebuild_sorted(entries) {
                    let kind = if e.is_dir() { "tree" } else { "blob" };
                    println!("{:06o} {} {}\t{}", e.mode, kind, e.id, String::from_utf8_lossy(&e.name));
                }
            }
            Object::Commit(_) | Object::Tag(_) => {
                std::io::stdout().write_all(&obj.body())?;
                if !obj.body().ends_with(b"\n") {
                    println!();
                }
            }
        },
        _ => unreachable!(),
    }
    Ok(0)
}

fn treebuild_sorted(entries: &[crate::object::TreeEntry]) -> Vec<crate::object::TreeEntry> {
    let mut v = entries.to_vec();
    v.sort_by_key(|e| crate::object::tree_sort_key(&e.name, e.is_dir()));
    v
}

pub fn ls_tree(args: &[String]) -> Result<i32> {
    let recursive = cli::has_flag(args, "-r");
    let revs = cli::positionals(args, &[]);
    let rev = revs
        .first()
        .ok_or_else(|| crate::error::Error::msg("ls-tree: a tree-ish is required"))?;
    let repo = Repo::discover()?;
    let odb = repo.odb();
    let id = walk::resolve_rev(&repo, &rev)?;
    let tree = treebuild::commit_tree(&odb, &id)?;
    if recursive {
        let flat = treebuild::flatten_tree(&odb, &tree)?;
        for (path, mode, oid) in flat {
            let kind = if mode == crate::index::MODE_GITLINK {
                "commit"
            } else {
                "blob"
            };
            println!(
                "{:06o} {} {}\t{}",
                mode,
                kind,
                oid,
                String::from_utf8_lossy(&path)
            );
        }
    } else {
        match odb.read(&tree)? {
            Object::Tree(entries) => {
                for e in treebuild_sorted(&entries) {
                    let kind = if e.is_dir() {
                        "tree"
                    } else if e.mode == crate::index::MODE_GITLINK {
                        "commit"
                    } else {
                        "blob"
                    };
                    println!(
                        "{:06o} {} {}\t{}",
                        e.mode,
                        kind,
                        e.id,
                        String::from_utf8_lossy(&e.name)
                    );
                }
            }
            other => {
                return err(format!(
                    "not a tree: {} ({})",
                    rev,
                    other.kind().as_str()
                ))
            }
        }
    }
    Ok(0)
}

pub fn ls_files(args: &[String]) -> Result<i32> {
    let _ = args;
    let repo = Repo::discover()?;
    let index = repo.index()?;
    for e in &index.entries {
        if e.stage != 0 {
            continue;
        }
        println!("{}", String::from_utf8_lossy(&e.path));
    }
    Ok(0)
}

/// Enumerate objects reachable from roots (refs, HEAD, index).
fn reachable(odb: &Odb, roots: Vec<ObjectId>, extra: Vec<ObjectId>) -> Result<std::collections::HashSet<ObjectId>> {
    let mut seen: std::collections::HashSet<ObjectId> = std::collections::HashSet::new();
    let mut stack: Vec<ObjectId> = roots;
    stack.extend(extra);
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        match odb.read(&id)? {
            Object::Blob(_) => {}
            Object::Tree(entries) => {
                for e in entries {
                    if e.mode != crate::index::MODE_GITLINK {
                        stack.push(e.id);
                    }
                }
            }
            Object::Commit(c) => {
                stack.push(c.tree);
                for p in c.parents {
                    stack.push(p);
                }
            }
            Object::Tag(t) => {
                stack.push(t.object);
            }
        }
    }
    Ok(seen)
}

pub fn gc(args: &[String]) -> Result<i32> {
    let _ = args; // --prune=now is the only mode we implement
    let repo = Repo::discover()?;
    let odb = repo.odb();

    // Roots: every ref, HEAD, and the index.
    let mut roots: Vec<ObjectId> = crate::refs::list_refs(&repo.gitdir, "refs")?
        .into_iter()
        .map(|(_, id)| id)
        .collect();
    if let Some(h) = crate::refs::resolve_head(&repo.gitdir)? {
        roots.push(h);
    }
    let index = repo.index()?;
    let index_ids: Vec<ObjectId> = index.entries.iter().map(|e| e.id).collect();

    let live = reachable(&odb, roots, index_ids)?;

    let mut removed = 0usize;
    for id in odb.loose_ids()? {
        if !live.contains(&id) {
            let hex = id.to_hex();
            let path = odb.dir.join(&hex[..2]).join(&hex[2..]);
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    println!("gc: pruned {} unreachable loose object(s)", removed);
    Ok(0)
}
