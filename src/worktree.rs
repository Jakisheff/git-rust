//! Worktree file operations, checkout, and status computation.

use crate::error::{err, Error, Result};
use crate::id::ObjectId;
use crate::index::{Index, IndexEntry, MODE_EXECUTABLE, MODE_SYMLINK};
use crate::object::Object;
use crate::repo::Repo;
use crate::treebuild::flatten_commit;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

pub fn path_str(path: &[u8]) -> Result<String> {
    String::from_utf8(path.to_vec()).map_err(|_| Error::msg("non-utf8 path"))
}

/// Write a blob's content into the worktree at `path` with the right mode.
pub fn write_file(workdir: &Path, path: &[u8], mode: u32, content: &[u8]) -> Result<()> {
    let rel = path_str(path)?;
    let abs = workdir.join(&rel);
    if let Some(parent) = abs.parent() {
        fs::create_dir_all(parent)?;
    }
    if mode == MODE_SYMLINK {
        let target = String::from_utf8(content.to_vec())
            .map_err(|_| Error::msg("non-utf8 symlink target"))?;
        #[cfg(unix)]
        {
            let _ = fs::remove_file(&abs);
            std::os::unix::fs::symlink(&target, &abs)?;
        }
        #[cfg(not(unix))]
        {
            fs::write(&abs, content)?;
        }
        return Ok(());
    }
    fs::write(&abs, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = if mode == MODE_EXECUTABLE { 0o755 } else { 0o644 };
        fs::set_permissions(&abs, fs::Permissions::from_mode(perms))?;
    }
    Ok(())
}

/// Remove a file from the worktree and prune now-empty parent directories.
pub fn remove_file(workdir: &Path, path: &[u8]) -> Result<()> {
    let rel = path_str(path)?;
    let abs = workdir.join(&rel);
    let _ = fs::remove_file(&abs);
    let mut dir = abs.parent().map(|p| p.to_path_buf());
    while let Some(d) = dir {
        if d == *workdir {
            break;
        }
        if fs::remove_dir(&d).is_err() {
            break;
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    Ok(())
}

/// Read worktree file content for hashing (symlink -> target bytes).
pub fn read_file_content(workdir: &Path, path: &[u8]) -> Result<Option<Vec<u8>>> {
    let rel = path_str(path)?;
    let abs = workdir.join(&rel);
    let md = match fs::symlink_metadata(&abs) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if md.file_type().is_symlink() {
        let target = fs::read_link(&abs)?;
        return Ok(Some(target.as_os_str().as_encoded_bytes().to_vec()));
    }
    Ok(Some(fs::read(&abs)?))
}

/// Update the worktree and index to exactly match a commit's tree
/// (tracked files only; untracked files are left alone).
pub fn checkout_tree(repo: &Repo, commit: &ObjectId, index: &mut Index) -> Result<()> {
    let workdir = repo.workdir()?.to_path_buf();
    let odb = repo.odb();
    let target = flatten_commit(&odb, commit)?;

    // Remove tracked files that are gone in the target.
    let target_paths: std::collections::BTreeSet<Vec<u8>> =
        target.iter().map(|(p, ..)| p.clone()).collect();
    for e in index.entries.clone() {
        if e.stage != 0 {
            continue;
        }
        if !target_paths.contains(&e.path) {
            remove_file(&workdir, &e.path)?;
            index.remove_path(&e.path);
        }
    }

    // Write target files and rebuild index entries from fs state.
    index.entries.clear();
    for (path, mode, id) in &target {
        if *mode == crate::index::MODE_GITLINK {
            return err(format!(
                "gitlinks (submodules) are not supported: {}",
                path_str(path)?
            ));
        }
        let content = match odb.read(id)? {
            Object::Blob(d) => d,
            other => {
                return err(format!(
                    "expected blob for {} but found {}",
                    path_str(path)?,
                    other.kind().as_str()
                ))
            }
        };
        write_file(&workdir, path, *mode, &content)?;
        let entry = IndexEntry::from_fs(&workdir, path, *id)?;
        index.entries.push(entry);
    }
    Ok(())
}

pub struct FileStatus {
    pub path: Vec<u8>,
    pub index_status: Option<char>,
    pub worktree_status: Option<char>,
}

fn index_flat(index: &Index) -> Vec<(Vec<u8>, u32, ObjectId)> {
    index
        .entries
        .iter()
        .filter(|e| e.stage == 0)
        .map(|e| (e.path.clone(), e.mode, e.id))
        .collect()
}

fn flat_sorted(mut v: Vec<(Vec<u8>, u32, ObjectId)>) -> Vec<(Vec<u8>, u32, ObjectId)> {
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// Staged changes (index vs HEAD), worktree changes (worktree vs index), untracked.
pub fn status(repo: &Repo, index: &Index) -> Result<(Vec<FileStatus>, Vec<Vec<u8>>)> {
    let odb = repo.odb();
    let workdir = repo.workdir()?.to_path_buf();

    // 1. index vs HEAD
    let head_flat = match repo.head_commit()? {
        Some(h) => flat_sorted(flatten_commit(&odb, &h)?),
        None => vec![],
    };
    let idx_flat = flat_sorted(index_flat(index));
    let staged = crate::diff::flat_changes(&head_flat, &idx_flat);

    let mut result: Vec<FileStatus> = Vec::new();
    for (path, change) in staged {
        let c = match change {
            crate::diff::Change::Added => 'A',
            crate::diff::Change::Deleted => 'D',
            crate::diff::Change::Modified => 'M',
        };
        result.push(FileStatus {
            path,
            index_status: Some(c),
            worktree_status: None,
        });
    }

    // 2. worktree vs index (stage-0 entries)
    for e in index.entries.iter().filter(|e| e.stage == 0) {
        let record = match result.iter_mut().find(|f| f.path == e.path) {
            Some(r) => r,
            None => {
                result.push(FileStatus {
                    path: e.path.clone(),
                    index_status: None,
                    worktree_status: None,
                });
                result.last_mut().unwrap()
            }
        };
        let abs = workdir.join(path_str(&e.path)?);
        match fs::symlink_metadata(&abs) {
            Err(_) => {
                record.worktree_status = Some('D');
            }
            Ok(md) => {
                #[cfg(unix)]
                let changed = {
                    let mtime_ok =
                        md.mtime() as u32 == e.mtime_s && md.mtime_nsec() as u32 == e.mtime_ns;
                    let size_ok = md.len() as u32 == e.size;
                    use std::os::unix::fs::PermissionsExt;
                    let exec = md.permissions().mode() & 0o111 != 0;
                    let mode_ok =
                        e.mode == if exec { MODE_EXECUTABLE } else { crate::index::MODE_REGULAR };
                    !mtime_ok || !size_ok || !mode_ok
                };
                #[cfg(not(unix))]
                let changed = md.len() as u32 != e.size;
                if changed {
                    // stat says maybe changed; compare content to be sure
                    match read_file_content(&workdir, &e.path)? {
                        Some(content) => {
                            let id =
                                crate::odb::hash_data(crate::object::ObjectKind::Blob, &content);
                            if id != e.id {
                                record.worktree_status = Some('M');
                            }
                        }
                        None => {
                            record.worktree_status = Some('D');
                        }
                    }
                }
            }
        }
    }
    // Drop records with no status at all.
    result.retain(|f| f.index_status.is_some() || f.worktree_status.is_some());

    // Conflicted paths -> unmerged (UU).
    for path in index.conflict_paths() {
        if let Some(r) = result.iter_mut().find(|f| f.path == path) {
            r.index_status = Some('U');
            r.worktree_status = Some('U');
        } else {
            result.push(FileStatus {
                path: path.clone(),
                index_status: Some('U'),
                worktree_status: Some('U'),
            });
        }
    }

    // 3. untracked files
    let mut untracked = Vec::new();
    let tracked: std::collections::HashSet<Vec<u8>> =
        index.entries.iter().map(|e| e.path.clone()).collect();
    collect_untracked(&workdir, &workdir, &tracked, &mut untracked)?;
    untracked.sort();

    result.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((result, untracked))
}

fn collect_untracked(
    root: &Path,
    dir: &Path,
    tracked: &std::collections::HashSet<Vec<u8>>,
    out: &mut Vec<Vec<u8>>,
) -> Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name();
        if name == ".git" {
            continue;
        }
        let p = e.path();
        let rel = p.strip_prefix(root).unwrap();
        let rel_bytes: Vec<u8> = rel.to_string_lossy().replace('\\', "/").into_bytes();
        if p.is_dir() {
            collect_untracked(root, &p, tracked, out)?;
        } else if !tracked.contains(&rel_bytes) {
            out.push(rel_bytes);
        }
    }
    Ok(())
}

/// List worktree files under a (possibly directory) path argument,
/// as (workdir-relative path bytes, absolute path) pairs.
pub fn expand_pathspec(workdir: &Path, spec: &str) -> Result<Vec<(Vec<u8>, PathBuf)>> {
    let cwd = std::env::current_dir()?;
    let abs = if Path::new(spec).is_absolute() {
        PathBuf::from(spec)
    } else {
        cwd.join(spec)
    };
    if !abs.starts_with(workdir) {
        return err(format!("pathspec '{}' is outside the repository", spec));
    }
    let rel_of = |p: &Path| -> Vec<u8> {
        p.strip_prefix(workdir)
            .map(|r| r.to_string_lossy().replace('\\', "/").into_bytes())
            .unwrap_or_default()
    };
    if abs.is_dir() {
        let mut files = Vec::new();
        collect_files(&abs, &mut files)?;
        files.sort();
        Ok(files.into_iter().map(|f| (rel_of(&f), f)).collect())
    } else if abs.exists() {
        Ok(vec![(rel_of(&abs), abs)])
    } else {
        err(format!("pathspec '{}' did not match any files", spec))
    }
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        if p.is_dir() {
            let name = e.file_name();
            if name == ".git" {
                continue;
            }
            collect_files(&p, out)?;
        } else {
            out.push(p);
        }
    }
    Ok(())
}
