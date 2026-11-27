//! Remote commands: clone, remote, fetch, push, pull (local transport only).

use crate::cli;
use crate::error::{err, Error, Result};
use crate::id::ObjectId;
use crate::object::Object;
use crate::refs;
use crate::repo::Repo;
use crate::walk;
use std::collections::HashSet;
use std::path::Path;

fn strip_file_scheme(url: &str) -> &str {
    url.trim().strip_prefix("file://").unwrap_or(url.trim())
}

fn remote_url(repo: &Repo, name: &str) -> Result<String> {
    let cfg = repo.config()?;
    match cfg.get("remote", Some(name), "url") {
        Some(u) => Ok(u),
        // git falls back to treating the remote name as a path/URL
        None if Path::new(name).exists() => Ok(name.to_string()),
        None => Err(crate::error::Error::Fatal(format!(
            "'{}' does not appear to be a git repository",
            name
        ))),
    }
}

fn open_remote_repo(url: &str) -> Result<Repo> {
    let path = strip_file_scheme(url);
    Repo::open(Path::new(path))
}

/// Copy every object reachable from `roots` from src to dst (loose in dst).
fn copy_objects(src: &Repo, dst: &Repo, roots: &[ObjectId]) -> Result<()> {
    let src_odb = src.odb();
    let dst_odb = dst.odb();
    let mut seen: HashSet<ObjectId> = HashSet::new();
    let mut stack: Vec<ObjectId> = roots.to_vec();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let obj = src_odb.read(&id)?;
        match &obj {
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
                for p in &c.parents {
                    stack.push(*p);
                }
            }
            Object::Tag(t) => {
                stack.push(t.object);
            }
        }
        if !dst_odb.exists(&id) {
            dst_odb.write(&obj)?;
        }
    }
    Ok(())
}

fn default_branch_of(src: &Repo) -> Result<String> {
    match refs::head_target(&src.gitdir)? {
        refs::Head::Branch(b) => {
            Ok(b.trim_start_matches("refs/heads/").to_string())
        }
        refs::Head::Detached(_) => {
            let heads = refs::list_refs(&src.gitdir, "refs/heads")?;
            Ok(heads
                .first()
                .map(|(n, _)| n.trim_start_matches("refs/heads/").to_string())
                .unwrap_or_else(|| "main".to_string()))
        }
    }
}

pub fn clone(args: &[String]) -> Result<i32> {
    let bare = cli::has_flag(args, "--bare");
    let pos = cli::positionals(args, &[]);
    let src = pos
        .first()
        .ok_or_else(|| Error::msg("clone: a source repository is required"))?;
    let src_url = strip_file_scheme(src).to_string();
    let src_repo = open_remote_repo(&src_url)?;

    let default_branch = default_branch_of(&src_repo)?;
    let src_path = Path::new(&src_url);
    let base = src_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".to_string());
    let base = base.trim_end_matches(".git").to_string();
    let dst = match pos.get(1) {
        Some(d) => d.clone(),
        None => {
            if bare {
                format!("{}.git", base)
            } else {
                base
            }
        }
    };
    println!("Cloning into '{}'{}", dst, if bare { " (bare)" } else { "" });
    let dst_repo = Repo::init(Path::new(&dst), bare, &default_branch)?;

    let heads = refs::list_refs(&src_repo.gitdir, "refs/heads")?;
    let tags = refs::list_refs(&src_repo.gitdir, "refs/tags")?;
    let mut roots: Vec<ObjectId> = Vec::new();

    if bare {
        for (name, id) in &heads {
            let short = name.trim_start_matches("refs/heads/");
            crate::util::atomic_write(
                &dst_repo.gitdir.join(format!("refs/heads/{}", short)),
                format!("{}\n", id).as_bytes(),
            )?;
            roots.push(*id);
        }
        for (name, id) in &tags {
            let short = name.trim_start_matches("refs/tags/");
            crate::util::atomic_write(
                &dst_repo.gitdir.join(format!("refs/tags/{}", short)),
                format!("{}\n", id).as_bytes(),
            )?;
            roots.push(*id);
        }
    } else {
        for (name, id) in &heads {
            let short = name.trim_start_matches("refs/heads/");
            crate::util::atomic_write(
                &dst_repo
                    .gitdir
                    .join(format!("refs/remotes/origin/{}", short)),
                format!("{}\n", id).as_bytes(),
            )?;
            roots.push(*id);
            if short == default_branch {
                crate::util::atomic_write(
                    &dst_repo.gitdir.join(format!("refs/heads/{}", short)),
                    format!("{}\n", id).as_bytes(),
                )?;
            }
        }
        for (name, id) in &tags {
            let short = name.trim_start_matches("refs/tags/");
            crate::util::atomic_write(
                &dst_repo.gitdir.join(format!("refs/tags/{}", short)),
                format!("{}\n", id).as_bytes(),
            )?;
            roots.push(*id);
        }
        // git clone writes a symref pointing at the default remote branch.
        crate::util::atomic_write(
            &dst_repo.gitdir.join("refs/remotes/origin/HEAD"),
            format!("ref: refs/remotes/origin/{}\n", default_branch).as_bytes(),
        )?;
        // Configure the origin remote with an absolute path.
        let abs = std::fs::canonicalize(src_path)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| src_url.clone());
        let mut cfg = dst_repo.config()?;
        cfg.set("remote", Some("origin"), "url", &abs);
        cfg.set(
            "remote",
            Some("origin"),
            "fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        );
        cfg.write(&dst_repo.gitdir.join("config"))?;
    }

    copy_objects(&src_repo, &dst_repo, &roots)?;

    if !bare {
        if let Some(id) =
            refs::read_ref(&dst_repo.gitdir, &format!("refs/heads/{}", default_branch))?
        {
            let commit = crate::treebuild::peel_to_commit(&dst_repo.odb(), &id)?;
            let mut index = dst_repo.index()?;
            worktree_checkout(&dst_repo, &commit, &mut index)?;
            index.write(&dst_repo.gitdir)?;
            // HEAD reflog entry, like git's clone
            let committer = crate::config::committer(&dst_repo.config()?)?;
            let abs = std::fs::canonicalize(src_path)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| src_url.clone());
            refs::log_entry(
                &dst_repo.gitdir,
                "HEAD",
                None,
                commit,
                &format!("clone: from {}", abs),
                &committer,
            );
        }
    }
    Ok(0)
}

fn worktree_checkout(repo: &Repo, commit: &ObjectId, index: &mut crate::index::Index) -> Result<()> {
    crate::worktree::checkout_tree(repo, commit, index)
}

pub fn remote(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    if cli::has_flag(args, "-v") {
        let cfg = repo.config()?;
        let mut names: Vec<String> = Vec::new();
        for (s, sub, _, _) in &cfg.entries {
            if s == "remote" {
                if let Some(n) = sub {
                    if !names.contains(n) {
                        names.push(n.clone());
                    }
                }
            }
        }
        names.sort();
        for n in names {
            let url = cfg.get("remote", Some(&n), "url").unwrap_or_default();
            println!("{}\t{} (fetch)", n, url);
            println!("{}\t{} (push)", n, url);
        }
        return Ok(0);
    }
    let pos = cli::positionals(args, &[]);
    match pos.first().map(|s| s.as_str()) {
        Some("add") => {
            let name = pos.get(1).ok_or_else(|| Error::msg("remote add: name and url required"))?;
            let url = pos.get(2).ok_or_else(|| Error::msg("remote add: name and url required"))?;
            let mut cfg = repo.config()?;
            if cfg.get("remote", Some(name), "url").is_some() {
                return err(format!("remote {} already exists", name));
            }
            cfg.set("remote", Some(name), "url", url);
            cfg.set(
                "remote",
                Some(name),
                "fetch",
                &format!("+refs/heads/*:refs/remotes/{}/*", name),
            );
            cfg.write(&repo.gitdir.join("config"))?;
            Ok(0)
        }
        Some(other) => {
            // `git remote <name>`: show info; unknown remote is exit 2
            let cfg = repo.config()?;
            if cfg.get("remote", Some(other), "url").is_none() {
                eprintln!("error: No such remote: '{}'", other);
                return Ok(2);
            }
            println!("{}", cfg.get("remote", Some(other), "url").unwrap());
            Ok(0)
        }
        _ => {
            let cfg = repo.config()?;
            let mut names: Vec<String> = Vec::new();
            for (s, sub, _, _) in &cfg.entries {
                if s == "remote" {
                    if let Some(n) = sub {
                        if !names.contains(n) {
                            names.push(n.clone());
                        }
                    }
                }
            }
            names.sort();
            for n in names {
                println!("{}", n);
            }
            Ok(0)
        }
    }
}

/// Fetch a remote; returns (short branch name, tip id) pairs.
fn do_fetch(repo: &Repo, remote_name: &str) -> Result<Vec<(String, ObjectId)>> {
    let url = remote_url(repo, remote_name)?;
    let remote_repo = open_remote_repo(&url)?;
    println!("From {}", url);
    let heads = refs::list_refs(&remote_repo.gitdir, "refs/heads")?;
    let mut out = Vec::new();
    let mut fetch_head = String::new();
    let committer = repo.committer()?;
    for (name, id) in &heads {
        let short = name.trim_start_matches("refs/heads/").to_string();
        let tracking = format!("refs/remotes/{}/{}", remote_name, short);
        let old = refs::read_ref(&repo.gitdir, &tracking)?;
        if old == Some(*id) {
            fetch_head.push_str(&format!("{}\t\tbranch '{}' of {}\n", id, short, url));
            continue;
        }
        copy_objects(&remote_repo, repo, &[*id])?;
        refs::update_ref(
            &repo.gitdir,
            &tracking,
            *id,
            &format!("fetch {}: {}", remote_name, short),
            &committer,
        )?;
        match old {
            None => println!(" * [new branch]      {}    -> {}/{}", short, remote_name, short),
            Some(o) => println!("   {}..{}  {}    -> {}/{}", o.short(), id.short(), short, remote_name, short),
        }
        fetch_head.push_str(&format!("{}\t{}\tbranch '{}' of {}\n", id, short, short, url));
        out.push((short, *id));
    }
    // Tags: copy ones we do not have yet.
    for (name, id) in refs::list_refs(&remote_repo.gitdir, "refs/tags")? {
        let short = name.trim_start_matches("refs/tags/");
        let local = format!("refs/tags/{}", short);
        if refs::read_ref(&repo.gitdir, &local)?.is_none() {
            copy_objects(&remote_repo, repo, &[id])?;
            crate::util::atomic_write(&repo.gitdir.join(&local), format!("{}\n", id).as_bytes())?;
            println!(" * [new tag]         {}     -> {}", short, short);
        }
    }
    crate::util::atomic_write(&repo.gitdir.join("FETCH_HEAD"), fetch_head.as_bytes())?;
    Ok(out)
}

pub fn fetch(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let pos = cli::positionals(args, &[]);
    let name = pos.first().cloned().unwrap_or_else(|| "origin".to_string());
    match pos.get(1) {
        // git fetch <remote> <refspec>: the source must exist remotely
        Some(refspec) => {
            let url = remote_url(&repo, &name)?;
            let remote_repo = open_remote_repo(&url)?;
            let src = match refspec.split_once(':') {
                Some((s, _)) => s.to_string(),
                None => refspec.clone(),
            };
            let remote_ref = if src.starts_with("refs/") {
                src.clone()
            } else {
                format!("refs/heads/{}", src)
            };
            let id = refs::read_ref(&remote_repo.gitdir, &remote_ref)?.ok_or_else(|| {
                crate::error::Error::Fatal(format!(
                    "couldn't find remote ref {}",
                    src
                ))
            })?;
            copy_objects(&remote_repo, &repo, &[id])?;
            let committer = repo.committer()?;
            let tracking = format!("refs/remotes/{}/{}", name, src);
            refs::update_ref(
                &repo.gitdir,
                &tracking,
                id,
                &format!("fetch {}: {}", name, src),
                &committer,
            )?;
            Ok(0)
        }
        None => {
            do_fetch(&repo, &name)?;
            Ok(0)
        }
    }
}

pub fn push(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let pos = cli::positionals(args, &[]);
    let force = cli::has_flag(args, "--force") || cli::has_flag(args, "-f");
    let (remote_name, specs) = match pos.len() {
        0 => ("origin".to_string(), Vec::new()),
        1 => (pos[0].clone(), Vec::new()),
        _ => (pos[0].clone(), pos[1..].to_vec()),
    };
    // git validates local src refspecs before resolving the remote:
    // an unborn repo fails with a soft error 1, not a remote fatal
    let specs = if specs.is_empty() {
        let cur = refs::current_branch(&repo.gitdir)?
            .ok_or_else(|| Error::msg("push: no current branch"))?;
        vec![cur]
    } else {
        specs
    };
    for spec in &specs {
        let src = match spec.split_once(':') {
            Some((s, _)) => s.to_string(),
            None => spec.clone(),
        };
        if !src.is_empty() {
            let local_ref = format!("refs/heads/{}", src);
            if refs::read_ref(&repo.gitdir, &local_ref)?.is_none() {
                eprintln!("error: src refspec {} does not match any", spec);
                return Ok(1);
            }
        }
    }
    let url = remote_url(&repo, &remote_name)?;
    let remote_repo = open_remote_repo(&url)?;
    let remote_odb = remote_repo.odb();

    // Compute updates first so "Everything up-to-date" prints alone.
    struct Update {
        src: String,
        dst: String,
        local_id: ObjectId,
        old: Option<ObjectId>,
    }
    let mut updates: Vec<Update> = Vec::new();
    let mut remote_has_refs = !refs::list_refs(&remote_repo.gitdir, "refs")?.is_empty();
    for spec in &specs {
        let (src, dst) = match spec.split_once(':') {
            Some((s, d)) => (s.to_string(), d.to_string()),
            None => (spec.clone(), spec.clone()),
        };
        if src.is_empty() && dst.is_empty() {
            // ':' matches nothing: "no refs in common" when the remote
            // has no refs at all
            if !remote_has_refs {
                continue;
            }
            continue;
        }
        let local_ref = format!("refs/heads/{}", src);
        let local_id = refs::read_ref(&repo.gitdir, &local_ref)?
            .ok_or_else(|| Error::msg(format!("src refspec {} does not match any", src)))?;
        let remote_ref = format!("refs/heads/{}", dst);

        // Refuse to update a checked-out branch of a non-bare remote.
        if !remote_repo.is_bare() {
            if let refs::Head::Branch(h) = refs::head_target(&remote_repo.gitdir)? {
                if h == remote_ref {
                    return err(format!(
                        "refusing to update checked out branch: {} of {}",
                        dst, url
                    ));
                }
            }
        }

        let old = refs::read_ref(&remote_repo.gitdir, &remote_ref)?;
        copy_objects(&repo, &remote_repo, &[local_id])?;
        if let Some(o) = old {
            if !force && !walk::is_ancestor(&remote_odb, &o, &local_id)? {
                return err(format!(
                    "failed to push some refs to '{}' (non-fast-forward, use --force)",
                    url
                ));
            }
        }
        updates.push(Update {
            src,
            dst,
            local_id,
            old,
        });
    }

    // refspec ':' with nothing in common: git exits 1
    let trivial: Vec<&String> = specs.iter().filter(|s| s.as_str() == ":").collect();
    if !trivial.is_empty() && updates.iter().all(|u| u.old.is_none()) {
        eprintln!("No refs in common and none specified; nothing to send");
        return Ok(1);
    }

    let changed = updates.iter().any(|u| u.old != Some(u.local_id));
    if !changed {
        println!("Everything up-to-date");
        return Ok(0);
    }
    println!("To {}", url);
    let committer = repo.committer()?;
    for u in &updates {
        if u.old == Some(u.local_id) {
            continue;
        }
        crate::util::atomic_write(
            &remote_repo.gitdir.join(format!("refs/heads/{}", u.dst)),
            format!("{}\n", u.local_id).as_bytes(),
        )?;
        // Update the local remote-tracking ref, like git push does.
        let tracking = format!("refs/remotes/{}/{}", remote_name, u.dst);
        refs::update_ref(
            &repo.gitdir,
            &tracking,
            u.local_id,
            &format!("update by push"),
            &committer,
        )?;
        match u.old {
            None => println!(" * [new branch]      {} -> {}", u.src, u.dst),
            Some(o) => println!("   {}..{}  {} -> {}", o.short(), u.local_id.short(), u.src, u.dst),
        }
    }
    Ok(0)
}

/// Fetch a single branch from a remote (git pull <remote> <branch>).
fn fetch_branch(repo: &Repo, remote_name: &str, branch: &str) -> Result<ObjectId> {
    let url = remote_url(repo, remote_name)?;
    let remote_repo = open_remote_repo(&url)?;
    let id = refs::read_ref(&remote_repo.gitdir, &format!("refs/heads/{}", branch))?
        .ok_or_else(|| {
            Error::msg(format!("pull: branch '{}' not found on {}", branch, remote_name))
        })?;
    copy_objects(&remote_repo, repo, &[id])?;
    let tracking = format!("refs/remotes/{}/{}", remote_name, branch);
    let committer = repo.committer()?;
    refs::update_ref(
        repo.gitdir.clone().as_path(),
        &tracking,
        id,
        &format!("fetch {}: {}", remote_name, branch),
        &committer,
    )?;
    crate::util::atomic_write(
        &repo.gitdir.join("FETCH_HEAD"),
        format!("{}\t\tbranch '{}' of {}\n", id, branch, url).as_bytes(),
    )?;
    Ok(id)
}

pub fn pull(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let pos = cli::positionals(args, &["-m"]);
    let message = cli::flag_value(args, "-m");
    let remote_name = pos
        .first()
        .cloned()
        .unwrap_or_else(|| "origin".to_string());
    let branch = pos.get(1).cloned();

    let branch = match branch {
        Some(b) => b,
        None => refs::current_branch(&repo.gitdir)?
            .ok_or_else(|| Error::msg("pull: no current branch"))?,
    };
    let theirs = fetch_branch(&repo, &remote_name, &branch)?;
    // git refuses divergent pulls without a configured strategy.
    if let Some(ours) = repo.head_commit()? {
        let odb = repo.odb();
        let ff = ours == theirs
            || walk::is_ancestor(&odb, &theirs, &ours)?
            || walk::is_ancestor(&odb, &ours, &theirs)?;
        if !ff {
            return crate::error::fatal(
                "Need to specify how to reconcile divergent branches.",
            );
        }
    }
    let label = format!("{}/{}", remote_name, branch);
    let url = remote_url(&repo, &remote_name)?;
    let message = message.or(Some(format!("Merge branch '{}' of {}\n", branch, url)));
    crate::commands::mergecmd::merge_into_head(&repo, theirs, &label, message)
}
