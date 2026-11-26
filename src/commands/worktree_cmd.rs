//! Worktree commands: add, rm, mv, status, checkout, reset.

use crate::cli;
use crate::error::{err, Error, Result};
use crate::id::ObjectId;
use crate::index::IndexEntry;
use crate::object::Object;
use crate::refs;
use crate::repo::Repo;
use crate::walk;
use crate::worktree;
use std::path::Path;

fn pathspec_to_rel(workdir: &Path, spec: &str) -> Result<Vec<u8>> {
    let cwd = std::env::current_dir()?;
    let abs = if Path::new(spec).is_absolute() {
        std::path::PathBuf::from(spec)
    } else {
        cwd.join(spec)
    };
    let rel = abs
        .strip_prefix(workdir)
        .map_err(|_| Error::msg(format!("pathspec '{}' is outside the repository", spec)))?;
    Ok(rel.to_string_lossy().replace('\\', "/").into_bytes())
}

fn stage_worktree_file(repo: &Repo, index: &mut crate::index::Index, rel: &[u8]) -> Result<()> {
    let workdir = repo.workdir()?.to_path_buf();
    let content = match worktree::read_file_content(&workdir, rel)? {
        Some(c) => c,
        None => {
            index.remove_path(rel);
            return Ok(());
        }
    };
    let id = repo.odb().write(&Object::Blob(content))?;
    let entry = IndexEntry::from_fs(&workdir, rel, id)?;
    index.set(entry);
    Ok(())
}

pub fn add(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let workdir = repo.workdir()?.to_path_buf();
    let mut index = repo.index()?;
    let specs = cli::positionals(args, &[]);
    if specs.is_empty() {
        return err("add: nothing specified");
    }
    for spec in &specs {
        match worktree::expand_pathspec(&workdir, spec) {
            Ok(files) => {
                for (rel, _abs) in files {
                    stage_worktree_file(&repo, &mut index, &rel)?;
                }
            }
            Err(e) => {
                // Stage a deletion when a tracked file is gone.
                let rel: Vec<u8> = spec.trim_start_matches("./").replace('\\', "/").into_bytes();
                if index.get(&rel).is_some() {
                    index.remove_path(&rel);
                } else {
                    return Err(e);
                }
            }
        }
    }
    index.write(&repo.gitdir)?;
    Ok(0)
}

pub fn rm(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let workdir = repo.workdir()?.to_path_buf();
    let mut index = repo.index()?;
    let specs = cli::positionals(args, &[]);
    if specs.is_empty() {
        return err("rm: a path is required");
    }
    for spec in &specs {
        let rel = pathspec_to_rel(&workdir, spec)?;
        if index.get(&rel).is_none() {
            return err(format!("rm: '{}' is not tracked", spec));
        }
        worktree::remove_file(&workdir, &rel)?;
        index.remove_path(&rel);
    }
    index.write(&repo.gitdir)?;
    Ok(0)
}

pub fn mv(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let workdir = repo.workdir()?.to_path_buf();
    let mut index = repo.index()?;
    let pos = cli::positionals(args, &[]);
    if pos.len() != 2 {
        return err("mv: usage: mgit mv <source> <destination>");
    }
    let src_rel = pathspec_to_rel(&workdir, &pos[0])?;
    let dst_rel = pathspec_to_rel(&workdir, &pos[1])?;
    let entry = index
        .get(&src_rel)
        .cloned()
        .ok_or_else(|| Error::msg(format!("mv: '{}' is not tracked", pos[0])))?;
    let src_abs = workdir.join(String::from_utf8_lossy(&src_rel).as_ref());
    let dst_abs = workdir.join(String::from_utf8_lossy(&dst_rel).as_ref());
    if let Some(parent) = dst_abs.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&src_abs, &dst_abs)?;
    index.remove_path(&src_rel);
    let mut new_entry = IndexEntry::from_fs(&workdir, &dst_rel, entry.id)?;
    new_entry.mode = entry.mode;
    index.set(new_entry);
    index.write(&repo.gitdir)?;
    Ok(0)
}

pub fn status(args: &[String]) -> Result<i32> {
    let porcelain = cli::has_flag(args, "--porcelain");
    let repo = Repo::discover()?;
    let index = repo.index()?;
    let (statuses, untracked) = worktree::status(&repo, &index)?;

    if porcelain {
        for f in &statuses {
            let x = f.index_status.unwrap_or(' ');
            let y = f.worktree_status.unwrap_or(' ');
            println!("{}{} {}", x, y, String::from_utf8_lossy(&f.path));
        }
        for u in &untracked {
            println!("?? {}", String::from_utf8_lossy(u));
        }
        return Ok(0);
    }

    // Long format.
    match refs::current_branch(&repo.gitdir)? {
        Some(b) => println!("On branch {}", b),
        None => {
            if let Some(h) = repo.head_commit()? {
                println!("HEAD detached at {}", h.short());
            }
        }
    }
    let staged: Vec<_> = statuses.iter().filter(|f| f.index_status.is_some()).collect();
    let unstaged: Vec<_> = statuses
        .iter()
        .filter(|f| f.worktree_status.is_some() && f.index_status != Some('U'))
        .collect();
    let conflicted: Vec<_> = statuses
        .iter()
        .filter(|f| f.index_status == Some('U'))
        .collect();

    if !staged.is_empty() {
        println!();
        println!("Changes to be committed:");
        for f in &staged {
            let label = match f.index_status.unwrap() {
                'A' => "new file",
                'M' => "modified",
                'D' => "deleted",
                _ => "unmerged",
            };
            println!("\t{}:   {}", label, String::from_utf8_lossy(&f.path));
        }
    }
    if !conflicted.is_empty() {
        println!();
        println!("Unmerged paths:");
        for f in &conflicted {
            println!("\tboth modified:   {}", String::from_utf8_lossy(&f.path));
        }
    }
    if !unstaged.is_empty() {
        println!();
        println!("Changes not staged for commit:");
        for f in &unstaged {
            let label = match f.worktree_status.unwrap() {
                'M' => "modified",
                'D' => "deleted",
                _ => "changed",
            };
            println!("\t{}:   {}", label, String::from_utf8_lossy(&f.path));
        }
    }
    if !untracked.is_empty() {
        println!();
        println!("Untracked files:");
        for u in &untracked {
            println!("\t{}", String::from_utf8_lossy(u));
        }
    }
    if statuses.is_empty() && untracked.is_empty() {
        println!("nothing to commit, working tree clean");
    } else {
        let any_staged = !staged.is_empty() || !conflicted.is_empty();
        println!(
            "{}",
            if any_staged {
                "  (use \"mgit commit\" to record)"
            } else {
                "no changes added to commit"
            }
        );
    }
    Ok(0)
}

pub fn checkout(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let odb = repo.odb();

    // checkout -b <name> [<start>]
    if let Some(name) = cli::flag_value(args, "-b") {
        let start = cli::positionals(args, &["-b"])
            .into_iter()
            .next()
            .unwrap_or_else(|| "HEAD".to_string());
        let commit = walk::resolve_commit(&repo, &start)?;
        if !refs::valid_branch_name(&name) {
            return err(format!("'{}' is not a valid branch name", name));
        }
        let refname = format!("refs/heads/{}", name);
        if refs::read_ref(&repo.gitdir, &refname)?.is_some() {
            return err(format!("a branch named '{}' already exists", name));
        }
        let head = repo.head_commit()?;
        if head != Some(commit) {
            let mut index = repo.index()?;
            worktree::checkout_tree(&repo, &commit, &mut index)?;
            index.write(&repo.gitdir)?;
        }
        let committer = repo.committer()?;
        refs::update_ref(
            &repo.gitdir,
            &refname,
            commit,
            &format!("branch: Created from {}", start),
            &committer,
        )?;
        refs::set_head_branch(&repo.gitdir, &refname)?;
        println!("Switched to a new branch '{}'", name);
        return Ok(0);
    }

    // checkout --ours/--theirs <path> (conflict resolution)
    if cli::has_flag(args, "--ours") || cli::has_flag(args, "--theirs") {
        let stage = if cli::has_flag(args, "--ours") { 2 } else { 3 };
        let side = if stage == 2 { "our" } else { "their" };
        let workdir = repo.workdir()?.to_path_buf();
        let mut index = repo.index()?;
        let specs = cli::positionals(args, &[]);
        if specs.is_empty() {
            return err("checkout: --ours/--theirs needs a path");
        }
        for spec in &specs {
            let rel = pathspec_to_rel(&workdir, spec)?;
            let entry = index
                .get_stage(&rel, stage)
                .cloned()
                .ok_or_else(|| Error::msg(format!("path '{}' does not have {} version", spec, side)))?;
            let content = match odb.read(&entry.id)? {
                Object::Blob(d) => d,
                other => {
                    return err(format!(
                        "expected blob but found {}",
                        other.kind().as_str()
                    ))
                }
            };
            worktree::write_file(&workdir, &rel, entry.mode, &content)?;
            let mut resolved = IndexEntry::from_fs(&workdir, &rel, entry.id)?;
            resolved.mode = entry.mode;
            index.resolve_conflict(&rel, resolved);
        }
        index.write(&repo.gitdir)?;
        return Ok(0);
    }

    // checkout [<tree-ish>] -- <path>...
    let dashdash = cli::after_dashdash(args);
    if !dashdash.is_empty() {
        let workdir = repo.workdir()?.to_path_buf();
        let mut index = repo.index()?;
        let before: Vec<String> = {
            let cut = args
                .iter()
                .position(|a| a == "--")
                .unwrap_or(args.len());
            cli::positionals(&args[..cut], &[])
        };
        let rev = before.first().cloned().unwrap_or_else(|| "HEAD".to_string());
        let commit = walk::resolve_commit(&repo, &rev)?;
        let flat = crate::treebuild::flatten_commit(&odb, &commit)?;
        for spec in &dashdash {
            let rel = pathspec_to_rel(&workdir, spec)?;
            let found = flat.iter().find(|(p, ..)| *p == rel).cloned();
            match found {
                Some((_, mode, id)) => {
                    let content = match odb.read(&id)? {
                        Object::Blob(d) => d,
                        other => {
                            return err(format!(
                                "expected blob but found {}",
                                other.kind().as_str()
                            ))
                        }
                    };
                    worktree::write_file(&workdir, &rel, mode, &content)?;
                    let entry = IndexEntry::from_fs(&workdir, &rel, id)?;
                    let mut entry = entry;
                    entry.mode = mode;
                    index.set(entry);
                }
                None => {
                    worktree::remove_file(&workdir, &rel)?;
                    index.remove_path(&rel);
                }
            }
        }
        index.write(&repo.gitdir)?;
        return Ok(0);
    }

    // checkout -- <path>... : restore from the index
    if cli::has_flag(args, "--") {
        // handled above when paths follow; bare "--" with no paths: error
        return err("checkout: no paths after '--'");
    }

    // checkout <rev>: switch branch or detach
    let rev = cli::positionals(args, &[])
        .into_iter()
        .next()
        .ok_or_else(|| Error::msg("checkout: a revision is required"))?;

    let branch_ref = format!("refs/heads/{}", rev);
    if let Some(id) = refs::read_ref(&repo.gitdir, &branch_ref)? {
        let commit = crate::treebuild::peel_to_commit(&odb, &id)?;
        let mut index = repo.index()?;
        worktree::checkout_tree(&repo, &commit, &mut index)?;
        index.write(&repo.gitdir)?;
        refs::set_head_branch(&repo.gitdir, &branch_ref)?;
        println!("Switched to branch '{}'", rev);
        return Ok(0);
    }

    // DWIM: create a local branch from a matching remote-tracking branch.
    let remotes: Vec<(String, ObjectId)> = refs::list_refs(&repo.gitdir, "refs/remotes")?
        .into_iter()
        .filter(|(n, _)| n.ends_with(&format!("/{}", rev)))
        .collect();
    if remotes.len() == 1 {
        let (rname, id) = &remotes[0];
        let commit = crate::treebuild::peel_to_commit(&odb, id)?;
        let mut index = repo.index()?;
        worktree::checkout_tree(&repo, &commit, &mut index)?;
        index.write(&repo.gitdir)?;
        let committer = repo.committer()?;
        refs::update_ref(
            &repo.gitdir,
            &branch_ref,
            commit,
            &format!("branch: Created from {}", rname),
            &committer,
        )?;
        refs::set_head_branch(&repo.gitdir, &branch_ref)?;
        let short = rname.trim_start_matches("refs/remotes/");
        println!("branch '{}' set up to track '{}'.", rev, short);
        println!("Switched to a new branch '{}'", rev);
        return Ok(0);
    }

    let commit = walk::resolve_commit(&repo, &rev)?;
    let mut index = repo.index()?;
    worktree::checkout_tree(&repo, &commit, &mut index)?;
    index.write(&repo.gitdir)?;
    let committer = repo.committer()?;
    refs::set_head_detached(&repo.gitdir, commit, "checkout: moving to <rev>", &committer)?;
    println!("Note: switching to '{}'.", rev);
    println!("HEAD is now at {} {}", commit.short(), commit_subject(&odb, &commit)?);
    Ok(0)
}

fn commit_subject(odb: &crate::odb::Odb, id: &ObjectId) -> Result<String> {
    match odb.read(id)? {
        Object::Commit(c) => Ok(c.message.lines().next().unwrap_or("").to_string()),
        _ => err("not a commit"),
    }
}

fn reset_index_to_tree(repo: &Repo, commit: &ObjectId, index: &mut crate::index::Index) -> Result<()> {
    let odb = repo.odb();
    let workdir = repo.workdir()?.to_path_buf();
    let flat = crate::treebuild::flatten_commit(&odb, commit)?;
    index.entries.clear();
    for (path, mode, id) in flat {
        let entry = match IndexEntry::from_fs(&workdir, &path, id) {
            Ok(mut e) => {
                e.mode = mode;
                e
            }
            Err(_) => IndexEntry {
                ctime_s: 0,
                ctime_ns: 0,
                mtime_s: 0,
                mtime_ns: 0,
                dev: 0,
                ino: 0,
                mode,
                uid: 0,
                gid: 0,
                size: 0,
                id,
                stage: 0,
                path: path.clone(),
            },
        };
        index.entries.push(entry);
    }
    Ok(())
}

pub fn reset(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let odb = repo.odb();
    let hard = cli::has_flag(args, "--hard");
    let soft = cli::has_flag(args, "--soft");

    let dashdash = cli::after_dashdash(args);
    let pos = cli::positionals(args, &[]);

    // Path reset: mgit reset [<rev>] -- <path>... (or reset <rev> <path>...)
    let paths: Vec<String> = if !dashdash.is_empty() {
        dashdash
    } else if pos.len() > 1 {
        pos[1..].to_vec()
    } else {
        Vec::new()
    };
    if !paths.is_empty() {
        let rev = pos.first().cloned().unwrap_or_else(|| "HEAD".to_string());
        let commit = walk::resolve_commit(&repo, &rev)?;
        let flat = crate::treebuild::flatten_commit(&odb, &commit)?;
        let workdir = repo.workdir()?.to_path_buf();
        let mut index = repo.index()?;
        for spec in &paths {
            let rel = pathspec_to_rel(&workdir, spec)?;
            let found = flat.iter().find(|(p, ..)| *p == rel).cloned();
            match found {
                Some((_, mode, id)) => {
                    let mut entry = IndexEntry::from_fs(&workdir, &rel, id)?;
                    entry.mode = mode;
                    index.set(entry);
                }
                None => {
                    index.remove_path(&rel);
                }
            }
        }
        index.write(&repo.gitdir)?;
        return Ok(0);
    }

    // Full reset.
    let rev = pos
        .first()
        .cloned()
        .unwrap_or_else(|| "HEAD".to_string());
    let commit = walk::resolve_commit(&repo, &rev)?;
    let committer = repo.committer()?;
    match refs::head_target(&repo.gitdir)? {
        refs::Head::Branch(b) => {
            refs::update_ref(
                &repo.gitdir,
                &b,
                commit,
                &format!("reset: moving to {}", rev),
                &committer,
            )?;
        }
        refs::Head::Detached(_) => {
            refs::set_head_detached(
                &repo.gitdir,
                commit,
                &format!("reset: moving to {}", rev),
                &committer,
            )?;
        }
    }
    if !soft {
        let mut index = repo.index()?;
        if hard {
            worktree::checkout_tree(&repo, &commit, &mut index)?;
        } else {
            reset_index_to_tree(&repo, &commit, &mut index)?;
        }
        index.write(&repo.gitdir)?;
    }
    println!(
        "HEAD is now at {} {}",
        commit.short(),
        commit_subject(&odb, &commit)?
    );
    Ok(0)
}
