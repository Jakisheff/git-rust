//! Repository discovery, init, and shared helpers.

use crate::config::ConfigFile;
use crate::error::{err, Error, Result};
use crate::index::Index;
use crate::object::{Object, Signature};
use crate::odb::Odb;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Repo {
    /// None for bare repositories.
    pub workdir: Option<PathBuf>,
    pub gitdir: PathBuf,
}

impl Repo {
    /// Find the repository containing the current working directory.
    /// Respects GIT_CEILING_DIRECTORIES: discovery stops at a ceiling.
    pub fn discover() -> Result<Repo> {
        let ceilings: Vec<PathBuf> = std::env::var("GIT_CEILING_DIRECTORIES")
            .map(|v| {
                v.split(':')
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default();
        let mut dir = std::env::current_dir()?;
        loop {
            if ceilings.iter().any(|c| c == &dir) {
                return crate::error::fatal(
                    "not a git repository (or any of the parent directories): .git",
                );
            }
            if let Some(repo) = Repo::open_at(&dir)? {
                return Ok(repo);
            }
            if !dir.pop() {
                return crate::error::fatal(
                    "not a git repository (or any of the parent directories): .git",
                );
            }
        }
    }

    /// Open a repository whose worktree root is `path`.
    pub fn open_at(path: &Path) -> Result<Option<Repo>> {
        let dot = path.join(".git");
        if dot.is_dir() {
            return Ok(Some(Repo {
                workdir: Some(path.to_path_buf()),
                gitdir: dot,
            }));
        }
        if dot.is_file() {
            let s = fs::read_to_string(&dot)?;
            if let Some(p) = s.trim().strip_prefix("gitdir:") {
                let p = p.trim();
                let gd = if Path::new(p).is_absolute() {
                    PathBuf::from(p)
                } else {
                    path.join(p)
                };
                return Ok(Some(Repo {
                    workdir: Some(path.to_path_buf()),
                    gitdir: gd,
                }));
            }
        }
        Ok(None)
    }

    /// Open a repo from a path that may be a worktree, a bare gitdir,
    /// or a `.git` directory itself.
    pub fn open(path: &Path) -> Result<Repo> {
        if let Some(r) = Repo::open_at(path)? {
            return Ok(r);
        }
        // Treat the path itself as a gitdir (bare repo or direct .git path).
        Repo::open_gitdir(path)
    }

    pub fn open_gitdir(gitdir: &Path) -> Result<Repo> {
        if !gitdir.join("HEAD").is_file() {
            return crate::error::fatal(format!(
                "repository '{}' does not exist",
                gitdir.display()
            ));
        }
        let cfg = ConfigFile::read(&gitdir.join("config"))?;
        let bare = cfg
            .get("core", None, "bare")
            .map(|v| v == "true")
            .unwrap_or(false);
        let workdir = if bare {
            None
        } else {
            gitdir.parent().map(|p| p.to_path_buf())
        };
        Ok(Repo {
            workdir,
            gitdir: gitdir.to_path_buf(),
        })
    }

    pub fn init(path: &Path, bare: bool, branch: &str) -> Result<Repo> {
        let gitdir = if bare {
            path.to_path_buf()
        } else {
            path.join(".git")
        };
        for d in [
            "objects/info",
            "objects/pack",
            "refs/heads",
            "refs/tags",
            "logs/refs/heads",
        ] {
            fs::create_dir_all(gitdir.join(d))?;
        }
        let head = gitdir.join("HEAD");
        if !head.exists() {
            crate::util::atomic_write(&head, format!("ref: refs/heads/{}\n", branch).as_bytes())?;
        }
        let cfg_path = gitdir.join("config");
        if !cfg_path.exists() {
            let mut cfg = ConfigFile::default();
            cfg.set("core", None, "repositoryformatversion", "0");
            cfg.set("core", None, "filemode", "true");
            cfg.set("core", None, "bare", if bare { "true" } else { "false" });
            if !bare {
                cfg.set("core", None, "logallrefupdates", "true");
            }
            cfg.write(&cfg_path)?;
        }
        let workdir = if bare {
            None
        } else {
            Some(path.to_path_buf())
        };
        Ok(Repo { workdir, gitdir })
    }

    pub fn odb(&self) -> Odb {
        Odb::new(&self.gitdir)
    }

    pub fn index(&self) -> Result<Index> {
        Index::read(&self.gitdir)
    }

    pub fn config(&self) -> Result<ConfigFile> {
        ConfigFile::read(&self.gitdir.join("config"))
    }

    pub fn workdir(&self) -> Result<&Path> {
        self.workdir
            .as_deref()
            .ok_or_else(|| Error::msg("this operation requires a worktree"))
    }

    pub fn committer(&self) -> Result<Signature> {
        crate::config::committer(&self.config()?)
    }

    pub fn author(&self) -> Result<Signature> {
        crate::config::author(&self.config()?)
    }

    pub fn is_bare(&self) -> bool {
        self.workdir.is_none()
    }

    /// Read a blob object.
    pub fn read_blob(&self, id: &crate::id::ObjectId) -> Result<Vec<u8>> {
        match self.odb().read(id)? {
            Object::Blob(d) => Ok(d),
            other => err(format!(
                "expected blob {} but found {}",
                id,
                other.kind().as_str()
            )),
        }
    }

    /// The full commit HEAD points to (error if unborn).
    pub fn head_commit(&self) -> Result<Option<crate::id::ObjectId>> {
        crate::refs::resolve_head(&self.gitdir)
    }
}
