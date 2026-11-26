//! Scenario model + JSONL corpus IO.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, Write};
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Scenario {
    pub id: String,
    pub seed: u64,
    pub class: String,
    pub steps: Vec<Step>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Filesystem operation applied to the worktree(s).
    Fs {
        op: FsOp,
        /// Logical dir: "repo", "clone", "bare", "base", "root".
        cwd: String,
    },
    /// Command run with both binaries ("both") or the git binary only
    /// ("git", used to build the shared packed base).
    Cmd {
        argv: Vec<String>,
        cwd: String,
        template: String,
        side: Side,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Both,
    Git,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum FsOp {
    Mkdir { path: String },
    Write { path: String, content: String },
    Append { path: String, line: String },
    ChmodX { path: String },
    Delete { path: String },
}

impl Scenario {
    pub fn read_corpus(path: &Path) -> std::io::Result<Vec<Scenario>> {
        let file = fs::File::open(path)?;
        let mut out = Vec::new();
        for line in std::io::BufReader::new(file).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            out.push(serde_json::from_str(&line).expect("bad corpus line"));
        }
        Ok(out)
    }

    pub fn write_corpus(path: &Path, scenarios: &[Scenario]) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = fs::File::create(path)?;
        for s in scenarios {
            let mut line = serde_json::to_string(s).unwrap();
            line.push('\n');
            f.write_all(line.as_bytes())?;
        }
        Ok(())
    }
}
