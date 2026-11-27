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
        // a nested repository cannot be staged as plain files
        // (the repo's own worktree root is not a nested repo)
        let spec_dir = workdir.join(spec.trim_end_matches('/'));
        if spec_dir != workdir && spec_dir.join(".git").exists() {
            return crate::error::fatal(format!(
                "'{}' does not have a commit checked out",
                spec
            ));
        }
        match worktree::expand_pathspec(&workdir, spec) {
            Ok(files) => {
                for (rel, _abs) in files {
                    stage_worktree_file(&repo, &mut index, &rel)?;
                }
            }
            Err(_e) => {
                // Stage a deletion when a tracked file is gone.
                let rel: Vec<u8> = spec.trim_start_matches("./").replace('\\', "/").into_bytes();
                if index.get(&rel).is_some() {
                    index.remove_path(&rel);
                } else {
                    return crate::error::fatal(format!(
                        "pathspec '{}' did not match any files",
                        spec
                    ));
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
            return crate::error::fatal(format!(
                "pathspec '{}' did not match any files",
                spec
            ));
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
    if pos.len() < 2 {
        return err("mv: usage: mgit mv <source> <destination>");
    }
    // multi-source move: the last argument is a directory destination
    if pos.len() > 2 {
        let (sources, dest) = pos.split_at(pos.len() - 1);
        let dest = &dest[0];
        let dest_dir = workdir.join(dest);
        if !dest_dir.is_dir() {
            return err("mv: destination is not a directory");
        }
        for src in sources {
            let src_rel = pathspec_to_rel(&workdir, src)?;
            let entry = index.get(&src_rel).cloned().ok_or_else(|| {
                crate::error::Error::Fatal(format!(
                    "bad source, source={}, destination={}",
                    src, dest
                ))
            })?;
            let basename = String::from_utf8_lossy(&src_rel)
                .rsplit('/')
                .next()
                .unwrap_or(src)
                .to_string();
            let dst_rel: Vec<u8> = format!("{}/{}", dest.trim_end_matches('/'), basename)
                .into_bytes();
            let src_abs = workdir.join(String::from_utf8_lossy(&src_rel).as_ref());
            let dst_abs = workdir.join(String::from_utf8_lossy(&dst_rel).as_ref());
            if let Err(e) = std::fs::rename(&src_abs, &dst_abs) {
                return crate::error::fatal(format!("renaming '{}' failed: {}", src, e));
            }
            index.remove_path(&src_rel);
            let mut new_entry = IndexEntry::from_fs(&workdir, &dst_rel, entry.id)?;
            new_entry.mode = entry.mode;
            index.set(new_entry);
        }
        index.write(&repo.gitdir)?;
        return Ok(0);
    }
    let src_rel = pathspec_to_rel(&workdir, &pos[0])?;
    let dst_rel = pathspec_to_rel(&workdir, &pos[1])?;
    let entry = index
        .get(&src_rel)
        .cloned()
        .ok_or_else(|| {
            crate::error::Error::Fatal(format!(
                "bad source, source={}, destination={}",
                pos[0], pos[1]
            ))
        })?;
    let src_abs = workdir.join(String::from_utf8_lossy(&src_rel).as_ref());
    let dst_abs = workdir.join(String::from_utf8_lossy(&dst_rel).as_ref());
    // git does not create the destination directory.
    if let Err(e) = std::fs::rename(&src_abs, &dst_abs) {
        return crate::error::fatal(format!(
            "renaming '{}' failed: {}",
            pos[0],
            e
        ));
    }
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
        if !refs::valid_branch_name(&name) {
            return err(format!("'{}' is not a valid branch name", name));
        }
        let refname = format!("refs/heads/{}", name);
        if refs::read_ref(&repo.gitdir, &refname)?.is_some() {
            return crate::error::fatal(format!("a branch named '{}' already exists", name));
        }
        let head = repo.head_commit()?;
        // Unborn HEAD: git checkout -b only moves HEAD, no ref is written;
        // an explicit start point must still resolve (fatal if it can't).
        let leftover = cli::positionals(args, &["-b"]);
        let explicit_start = !leftover.is_empty();
        let commit = if head.is_none() && !explicit_start {
            None
        } else {
            Some(walk::resolve_commit(&repo, &start)?)
        };
        if let (Some(commit), Some(_)) = (commit, head) {
            if repo.head_commit()? != Some(commit) {
                let mut index = repo.index()?;
                worktree::checkout_tree(&repo, &commit, &mut index)?;
                index.write(&repo.gitdir)?;
            }
        }
        let old_head = repo.head_commit()?;
        let from_name = match refs::current_branch(&repo.gitdir)? {
            Some(b) => b,
            None => old_head.map(|h| h.short()).unwrap_or_else(|| "HEAD".into()),
        };
        let committer = repo.committer()?;
        if let Some(commit) = commit {
            refs::update_ref(
                &repo.gitdir,
                &refname,
                commit,
                &format!("branch: Created from {}", start),
                &committer,
            )?;
        }
        refs::set_head_branch(&repo.gitdir, &refname)?;
        if old_head.is_some() {
            refs::checkout_reflog(&repo.gitdir, old_head, &from_name, &name, &committer);
        }
        println!("Switched to a new branch '{}'", name);
        return Ok(0);
    }

    // checkout --ours/--theirs <path>: restore the worktree file only,
    // the index stays conflicted until `mgit add` (matches git).
    if cli::has_flag(args, "--ours") || cli::has_flag(args, "--theirs") {
        let stage = if cli::has_flag(args, "--ours") { 2 } else { 3 };
        let side = if stage == 2 { "our" } else { "their" };
        let workdir = repo.workdir()?.to_path_buf();
        let index = repo.index()?;
        let specs = cli::positionals(args, &[]);
        if specs.is_empty() {
            return crate::error::fatal("--ours/--theirs needs a path");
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
        if before.is_empty() {
            // git checkout -- <path> restores from the INDEX.
            for spec in &dashdash {
                let rel = pathspec_to_rel(&workdir, spec)?;
                match index.get(&rel).cloned() {
                    Some(entry) => {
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
                    }
                    None => {
                        return err(format!(
                            "pathspec '{}' did not match any file(s) known to mgit",
                            spec
                        ))
                    }
                }
            }
            index.write(&repo.gitdir)?;
            return Ok(0);
        }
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
        let old_head = repo.head_commit()?;
        let from_name = match refs::current_branch(&repo.gitdir)? {
            Some(b) => b,
            None => old_head.map(|h| h.short()).unwrap_or_else(|| "HEAD".into()),
        };
        let mut index = repo.index()?;
        worktree::checkout_tree(&repo, &commit, &mut index)?;
        index.write(&repo.gitdir)?;
        refs::set_head_branch(&repo.gitdir, &branch_ref)?;
        let committer = repo.committer()?;
        refs::checkout_reflog(&repo.gitdir, old_head, &from_name, &rev, &committer);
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
        let old_head = repo.head_commit()?;
        let from_name = match refs::current_branch(&repo.gitdir)? {
            Some(b) => b,
            None => old_head.map(|h| h.short()).unwrap_or_else(|| "HEAD".into()),
        };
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
        refs::checkout_reflog(&repo.gitdir, old_head, &from_name, &rev, &committer);
        let short = rname.trim_start_matches("refs/remotes/");
        println!("branch '{}' set up to track '{}'.", rev, short);
        println!("Switched to a new branch '{}'", rev);
        return Ok(0);
    }

    // A bad pathspec is a soft error in git (exit 1).
    let commit = match walk::resolve_commit(&repo, &rev) {
        Ok(c) => c,
        Err(_) => {
            eprintln!(
                "error: pathspec '{}' did not match any file(s) known to mgit",
                rev
            );
            return Ok(1);
        }
    };
    let old_head = repo.head_commit()?;
    let from_name = match refs::current_branch(&repo.gitdir)? {
        Some(b) => b,
        None => old_head.map(|h| h.short()).unwrap_or_else(|| "HEAD".into()),
    };
    let mut index = repo.index()?;
    worktree::checkout_tree(&repo, &commit, &mut index)?;
    index.write(&repo.gitdir)?;
    let committer = repo.committer()?;
    crate::util::atomic_write(&repo.gitdir.join("HEAD"), format!("{}\n", commit).as_bytes())?;
    refs::checkout_reflog(&repo.gitdir, old_head, &from_name, &commit.short(), &committer);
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
    let explicit_rev = pos.first().cloned();
    let rev = explicit_rev
        .clone()
        .unwrap_or_else(|| "HEAD".to_string());
    let committer = repo.committer()?;
    // Unborn HEAD with an implicit HEAD: git resets to the empty state.
    let unborn_default = repo.head_commit()?.is_none() && explicit_rev.is_none();
    let commit = if unborn_default {
        None
    } else {
        Some(walk::resolve_commit(&repo, &rev)?)
    };
    if let Some(commit) = commit {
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
    }
    if !soft {
        let mut index = repo.index()?;
        match commit {
            Some(commit) => {
                if hard {
                    worktree::checkout_tree(&repo, &commit, &mut index)?;
                } else {
                    reset_index_to_tree(&repo, &commit, &mut index)?;
                }
            }
            None => {
                // unborn: git's reset --hard deletes files that were in the
                // index (they were tracked) and empties the index.
                if hard {
                    let workdir = repo.workdir()?.to_path_buf();
                    let paths: Vec<Vec<u8>> = index
                        .entries
                        .iter()
                        .filter(|e| e.stage == 0)
                        .map(|e| e.path.clone())
                        .collect();
                    for p in paths {
                        worktree::remove_file(&workdir, &p)?;
                    }
                }
                index.entries.clear();
            }
        }
        index.write(&repo.gitdir)?;
    }
    match commit {
        Some(commit) => println!(
            "HEAD is now at {} {}",
            commit.short(),
            commit_subject(&odb, &commit)?
        ),
        None => println!("HEAD is now at (unborn)"),
    }
    Ok(0)
}
