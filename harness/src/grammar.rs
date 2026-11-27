//! Scenario grammar: one builder per state class. Generation is fully
//! seeded and reproducible; the corpus on disk is the source of truth.

use crate::model::{FsOp, Scenario, Side, Step};
use crate::rng::Rng;
use std::collections::BTreeMap;
use crate::runner::base_epoch_for;

pub const CLASSES: [&str; 8] = [
    "linear",
    "branches",
    "rebase",
    "unborn",
    "detached",
    "gcreflog",
    "remote",
    "packed",
];

pub fn generate(count: usize, seed_start: u64) -> Vec<Scenario> {
    generate_weighted(count, seed_start, &BTreeMap::new())
}

/// Weighted generation: classes with higher historical divergence yield
/// get proportionally more scenarios (adaptive corpus growth).
pub fn generate_weighted(
    count: usize,
    seed_start: u64,
    weights: &BTreeMap<String, f64>,
) -> Vec<Scenario> {
    let effective: Vec<f64> = CLASSES
        .iter()
        .map(|c| weights.get(*c).copied().unwrap_or(1.0).max(0.1))
        .collect();
    let total: f64 = effective.iter().sum();
    let mut out = Vec::new();
    let mut counts = vec![0usize; CLASSES.len()];
    for i in 0..count {
        // deterministic weighted round-robin: pick the class that is
        // most behind its quota
        let mut best = 0usize;
        let mut best_deficit = f64::NEG_INFINITY;
        for (ci, w) in effective.iter().enumerate() {
            let quota = *w / total * (i + 1) as f64;
            let deficit = quota - counts[ci] as f64;
            if deficit > best_deficit {
                best_deficit = deficit;
                best = ci;
            }
        }
        counts[best] += 1;
        let class = CLASSES[best];
        let seed = seed_start + i as u64;
        let rng = Rng::new(seed);
        out.push(Scenario {
            id: format!("s{:05}", i),
            seed,
            class: class.to_string(),
            steps: build(class, seed, rng),
        });
    }
    out
}

struct G {
    rng: Rng,
    seed: u64,
    steps: Vec<Step>,
}

impl G {
    fn cmd(&mut self, template: &str, cwd: &str, argv: &[&str]) {
        self.steps.push(Step::Cmd {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: cwd.to_string(),
            template: template.to_string(),
            side: Side::Both,
        });
    }

    fn git(&mut self, template: &str, cwd: &str, argv: &[&str]) {
        self.steps.push(Step::Cmd {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: cwd.to_string(),
            template: template.to_string(),
            side: Side::Git,
        });
    }

    fn write(&mut self, cwd: &str, path: &str, content: &str) {
        self.steps.push(Step::Fs {
            op: FsOp::Write {
                path: path.to_string(),
                content: content.to_string(),
            },
            cwd: cwd.to_string(),
        });
    }

    /// Write a file with "<prefix> <random-name>\n" content.
    fn write_named(&mut self, cwd: &str, path: &str, prefix: &str) {
        let nm = self.rng.name();
        let content = format!("{} {}\n", prefix, nm);
        self.write(cwd, path, &content);
    }

    fn chmodx(&mut self, cwd: &str, path: &str) {
        self.steps.push(Step::Fs {
            op: FsOp::ChmodX {
                path: path.to_string(),
            },
            cwd: cwd.to_string(),
        });
    }

    fn n(&self) -> usize {
        self.steps.len()
    }

    fn name(&mut self) -> String {
        self.rng.name()
    }

    /// A whitelisted read command, sprinkled into scenarios.
    fn read_probe(&mut self, tracked: &[String]) {
        let pick = self.rng.below(9);
        match pick {
            0 => self.cmd("log", "repo", &["log", "--oneline"]),
            1 => self.cmd("log", "repo", &["log", "--oneline", "--all"]),
            2 => self.cmd("status", "repo", &["status", "--porcelain"]),
            3 => self.cmd("ls-files", "repo", &["ls-files"]),
            4 => self.cmd("ls-tree", "repo", &["ls-tree", "HEAD"]),
            5 => self.cmd("ls-tree", "repo", &["ls-tree", "-r", "HEAD"]),
            6 => {
                if tracked.is_empty() {
                    self.cmd("cat-file", "repo", &["cat-file", "-t", "HEAD"]);
                } else {
                    let f = self.rng.pick(tracked).clone();
                    self.cmd(
                        "cat-file",
                        "repo",
                        &["cat-file", "-p", &format!("HEAD:{}", f)],
                    );
                }
            }
            7 => {
                // root tree listing: exercises cat-file -p on a tree
                self.cmd("cat-file", "repo", &["cat-file", "-p", "HEAD^{tree}"]);
            }
            _ => self.cmd("tag", "repo", &["tag"]),
        }
    }

    /// log --oneline --since=<absolute date of an earlier step's commit>.
    fn since_probe(&mut self) {
        if self.n() < 3 {
            return;
        }
        let k = self.rng.range(1, self.n());
        let base = base_epoch_for(self.seed);
        let epoch = base + k as i64 * 60;
        let d = fmt_utc(epoch);
        self.cmd("log", "repo", &["log", "--oneline", "--since", &d]);
    }
}

pub fn build(class: &str, seed: u64, rng: Rng) -> Vec<Step> {
    let g = G {
        rng,
        seed,
        steps: Vec::new(),
    };
    match class {
        "linear" => linear(g),
        "branches" => branches(g),
        "rebase" => rebase(g),
        "unborn" => unborn(g),
        "detached" => detached(g),
        "gcreflog" => gcreflog(g),
        "remote" => remote(g),
        "packed" => packed(g),
        _ => linear(g),
    }
    .steps
}

fn linear(mut g: G) -> G {
    let n_commits = g.rng.range(3, 8);
    g.cmd("init", "repo", &["init", "-b", "main"]);
    let mut tracked: Vec<String> = Vec::new();
    let paths = ["a.txt", "b.txt", "lib.txt", "lib/f.txt", "run.sh", "lib/deep/n.txt"];
    for i in 0..n_commits {
        let path = g.rng.pick(&paths).to_string();
        g.write_named("repo", &path, &format!("v{}", i));
        if path == "run.sh" && g.rng.chance(30) {
            g.chmodx("repo", &path);
        }
        if !tracked.contains(&path) {
            tracked.push(path.clone());
        }
        if g.rng.chance(20) {
            g.cmd("add", "repo", &["add", "."]);
        } else {
            g.cmd("add", "repo", &["add", &path]);
        }
        g.cmd("commit", "repo", &["commit", "-m", &format!("c{}", i)]);
        if i >= 1 && g.rng.chance(30) {
            g.cmd("tag", "repo", &["tag", &format!("v{}", i)]);
        }
        if g.rng.chance(50) {
            g.read_probe(&tracked);
        }
        if g.rng.chance(25) {
            g.since_probe();
        }
    }
    let tail = g.rng.below(6);
    match tail {
        0 => {
            let b = g.name();
            g.cmd("branch", "repo", &["branch", &b]);
            g.cmd("checkout", "repo", &["checkout", &b]);
            g.write_named("repo", "t.txt", "t");
            g.cmd("add", "repo", &["add", "t.txt"]);
            g.cmd("commit", "repo", &["commit", "-m", "tail"]);
            g.cmd("checkout", "repo", &["checkout", "main"]);
            g.cmd("merge", "repo", &["merge", &b]);
        }
        1 => {
            g.cmd("reset", "repo", &["reset", "--hard", "HEAD~1"]);
            g.write_named("repo", "r.txt", "r");
            g.cmd("add", "repo", &["add", "r.txt"]);
            g.cmd("commit", "repo", &["commit", "-m", "after-reset"]);
        }
        2 => {
            g.cmd("revert", "repo", &["revert", "HEAD"]);
        }
        3 => {
            g.cmd("reflog-expire", "repo", &["reflog", "expire", "--expire=now", "--all"]);
            g.cmd("gc", "repo", &["gc", "--prune=now"]);
            g.write_named("repo", "z.txt", "z");
            g.cmd("add", "repo", &["add", "z.txt"]);
            g.cmd("commit", "repo", &["commit", "-m", "after-gc"]);
        }
        4 => {
            g.cmd("rm", "repo", &["rm", "a.txt"]);
            g.cmd("commit", "repo", &["commit", "-m", "rm-a"]);
        }
        _ => {
            g.cmd("mv", "repo", &["mv", "a.txt", "lib/moved.txt"]);
            g.cmd("commit", "repo", &["commit", "-m", "moved"]);
        }
    }
    g.read_probe(&tracked);
    g
}

fn branches(mut g: G) -> G {
    g.cmd("init", "repo", &["init", "-b", "main"]);
    g.write("repo", "a.txt", "base\n");
    g.cmd("add", "repo", &["add", "a.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "base"]);
    g.write_named("repo", "b.txt", "b");
    g.cmd("add", "repo", &["add", "b.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "b"]);
    g.cmd("checkout-b", "repo", &["checkout", "-b", "greet"]);
    g.write_named("repo", "lib/greeter.txt", "greeter");
    g.cmd("add", "repo", &["add", "lib/greeter.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "greeter"]);
    g.write_named("repo", "a.txt", "greet");
    g.cmd("add", "repo", &["add", "a.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "a-greet"]);
    g.cmd("checkout", "repo", &["checkout", "main"]);
    g.write_named("repo", "README.md", "readme");
    g.cmd("add", "repo", &["add", "README.md"]);
    g.cmd("commit", "repo", &["commit", "-m", "readme"]);
    let conflict = g.rng.chance(70);
    if conflict {
        g.write_named("repo", "a.txt", "main");
        g.cmd("add", "repo", &["add", "a.txt"]);
        g.cmd("commit", "repo", &["commit", "-m", "a-main"]);
    }
    if conflict {
        g.cmd("merge", "repo", &["merge", "greet"]);
        g.cmd("checkout-ours", "repo", &["checkout", "--ours", "a.txt"]);
        g.cmd("add", "repo", &["add", "a.txt"]);
        g.cmd("commit", "repo", &["commit", "-m", "resolved-ours"]);
    } else {
        g.cmd("merge", "repo", &["merge", "greet"]);
    }
    // tag/branch name collision probe (resolution order)
    if g.rng.chance(50) {
        g.cmd("tag", "repo", &["tag", "greet"]);
        g.cmd("cat-file", "repo", &["cat-file", "-p", "greet"]);
        g.cmd("checkout", "repo", &["checkout", "greet"]);
        g.cmd("checkout", "repo", &["checkout", "main"]);
    }
    g.cmd("log", "repo", &["log", "--oneline", "--all"]);
    g.cmd("status", "repo", &["status", "--porcelain"]);
    g.cmd("ls-tree", "repo", &["ls-tree", "-r", "HEAD"]);
    g
}

fn rebase(mut g: G) -> G {
    g.cmd("init", "repo", &["init", "-b", "main"]);
    g.write("repo", "a.txt", "base\n");
    g.cmd("add", "repo", &["add", "a.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "base"]);
    g.cmd("checkout-b", "repo", &["checkout", "-b", "greet"]);
    g.write_named("repo", "a.txt", "greet");
    g.cmd("add", "repo", &["add", "a.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "a-greet"]);
    g.write_named("repo", "g.txt", "g");
    g.cmd("add", "repo", &["add", "g.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "g"]);
    g.cmd("checkout", "repo", &["checkout", "main"]);
    g.write_named("repo", "a.txt", "main");
    g.cmd("add", "repo", &["add", "a.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "a-main"]);
    g.cmd("checkout", "repo", &["checkout", "greet"]);
    g.cmd("merge", "repo", &["merge", "main"]);
    g.cmd("checkout-ours", "repo", &["checkout", "--ours", "a.txt"]);
    g.cmd("add", "repo", &["add", "a.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "resolved"]);
    g.cmd("reset", "repo", &["reset", "--hard", "HEAD~1"]);
    g.cmd("rebase", "repo", &["rebase", "main"]);
    g.cmd("checkout-ours", "repo", &["checkout", "--ours", "a.txt"]);
    g.cmd("add", "repo", &["add", "a.txt"]);
    g.cmd("rebase-continue", "repo", &["rebase", "--continue"]);
    g.cmd("checkout", "repo", &["checkout", "main"]);
    g.cmd("merge", "repo", &["merge", "greet"]);
    g.cmd("log", "repo", &["log", "--oneline", "--all"]);
    g
}

fn unborn(mut g: G) -> G {
    g.cmd("init", "repo", &["init", "-b", "main"]);
    let n_ops = g.rng.range(4, 9);
    let mut made_file = false;
    for _i in 0..n_ops {
        let op = g.rng.below(12);
        match op {
            0 => g.cmd("log", "repo", &["log", "--oneline"]),
            1 => g.cmd("log", "repo", &["log", "--oneline", "--all"]),
            2 => g.cmd("status", "repo", &["status", "--porcelain"]),
            3 => g.cmd("ls-files", "repo", &["ls-files"]),
            4 => g.cmd("tag", "repo", &["tag"]),
            5 => {
                let n = g.name();
                g.cmd("tag", "repo", &["tag", &n]);
            }
            6 => {
                let n = g.name();
                g.cmd("branch", "repo", &["branch", &n]);
            }
            7 => {
                let n = g.name();
                g.cmd("checkout-b", "repo", &["checkout", "-b", &n]);
            }
            8 => g.cmd("commit", "repo", &["commit", "-m", "orphan"]),
            9 => g.cmd("reset", "repo", &["reset"]),
            10 => {
                g.write_named("repo", "u.txt", "u");
                made_file = true;
                if g.rng.chance(50) {
                    g.cmd("add", "repo", &["add", "u.txt"]);
                }
            }
            _ => {
                g.cmd("reset", "repo", &["reset", "--hard"]);
            }
        }
        if made_file && g.rng.chance(30) {
            g.cmd("checkout", "repo", &["checkout", "--", "u.txt"]);
        }
    }
    g.cmd("status", "repo", &["status", "--porcelain"]);
    g
}

fn detached(mut g: G) -> G {
    g.cmd("init", "repo", &["init", "-b", "main"]);
    for i in 0..3 {
        g.write_named("repo", &format!("d{}.txt", i), &format!("d{}", i));
        g.cmd("add", "repo", &["add", &format!("d{}.txt", i)]);
        g.cmd("commit", "repo", &["commit", "-m", &format!("d{}", i)]);
    }
    g.cmd("tag", "repo", &["tag", "v1"]);
    g.cmd("checkout", "repo", &["checkout", "HEAD~1"]);
    g.write_named("repo", "det.txt", "det");
    g.cmd("add", "repo", &["add", "det.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "detached-commit"]);
    g.cmd("log", "repo", &["log", "--oneline", "--all"]);
    g.cmd("checkout", "repo", &["checkout", "main"]);
    if g.rng.chance(50) {
        g.cmd("checkout", "repo", &["checkout", "v1"]);
        g.cmd("checkout", "repo", &["checkout", "main"]);
    }
    g.cmd("log", "repo", &["log", "--oneline", "--all"]);
    g.cmd("status", "repo", &["status", "--porcelain"]);
    g
}

fn gcreflog(mut g: G) -> G {
    g.cmd("init", "repo", &["init", "-b", "main"]);
    for i in 0..4 {
        g.write_named("repo", &format!("g{}.txt", i), &format!("g{}", i));
        g.cmd("add", "repo", &["add", &format!("g{}.txt", i)]);
        g.cmd("commit", "repo", &["commit", "-m", &format!("g{}", i)]);
    }
    g.cmd("tag", "repo", &["tag", "v1"]);
    g.cmd("revert", "repo", &["revert", "HEAD"]);
    g.cmd("tag", "repo", &["tag", "oops"]);
    g.cmd("reset", "repo", &["reset", "--hard", "v1"]);
    g.cmd("tag", "repo", &["tag", "-d", "oops"]);
    g.cmd("reflog-expire", "repo", &["reflog", "expire", "--expire=now", "--all"]);
    g.cmd("gc", "repo", &["gc", "--prune=now"]);
    g.write_named("repo", "post.txt", "post");
    g.cmd("add", "repo", &["add", "post.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "post-gc"]);
    g.cmd("log", "repo", &["log", "--oneline", "--all"]);
    g.cmd("status", "repo", &["status", "--porcelain"]);
    g
}

fn remote(mut g: G) -> G {
    g.cmd("init", "repo", &["init", "-b", "main"]);
    for i in 0..3 {
        g.write_named("repo", &format!("m{}.txt", i), &format!("m{}", i));
        g.cmd("add", "repo", &["add", &format!("m{}.txt", i)]);
        g.cmd("commit", "repo", &["commit", "-m", &format!("m{}", i)]);
    }
    g.cmd("checkout-b", "repo", &["checkout", "-b", "greet"]);
    g.write_named("repo", "gr.txt", "gr");
    g.cmd("add", "repo", &["add", "gr.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "gr"]);
    g.cmd("checkout", "repo", &["checkout", "main"]);
    g.cmd("clone", "root", &["clone", "repo", "clone"]);
    g.cmd("fetch", "clone", &["fetch"]);
    g.cmd("merge", "clone", &["merge", "origin/main"]);
    g.cmd("checkout", "clone", &["checkout", "greet"]);
    g.cmd("push", "clone", &["push", "origin", "greet"]);
    g.cmd("remote-v", "clone", &["remote", "-v"]);
    g.cmd("clone-bare", "root", &["clone", "--bare", "repo", "bare"]);
    g.cmd("remote-add", "repo", &["remote", "add", "shared", "../bare"]);
    g.write_named("repo", "sh.txt", "sh");
    g.cmd("add", "repo", &["add", "sh.txt"]);
    g.cmd("commit", "repo", &["commit", "-m", "shared-push"]);
    g.cmd("push", "repo", &["push", "shared", "main"]);
    g.cmd("remote-add", "clone", &["remote", "add", "shared", "../bare"]);
    g.cmd("pull", "clone", &["pull", "shared", "main"]);
    g.cmd("log", "repo", &["log", "--oneline", "--all"]);
    g.cmd("log", "clone", &["log", "--oneline", "--all"]);
    g
}

fn packed(mut g: G) -> G {
    // Shared base built by real git only, then packed by gc.
    g.git("init", "base", &["init", "-b", "main"]);
    let n = g.rng.range(6, 10);
    for i in 0..n {
        let similar = format!("line {} of file\n", i);
        g.write("base", "f.txt", &similar);
        g.git("add", "base", &["add", "f.txt"]);
        g.git("commit", "base", &["commit", "-m", &format!("b{}", i)]);
    }
    g.git("branch", "base", &["branch", "greet"]);
    g.write_named("base", "side.txt", "side");
    g.git("add", "base", &["add", "side.txt"]);
    g.git("commit", "base", &["commit", "-m", "side"]);
    g.git("gc", "base", &["gc", "--prune=now"]);
    g.write_named("base", "loose.txt", "loose");
    g.git("add", "base", &["add", "loose.txt"]);
    g.git("commit", "base", &["commit", "-m", "loose"]);
    // both binaries clone from the packed shared base
    g.cmd("clone", "root", &["clone", "../base", "clone"]);
    g.cmd("log", "clone", &["log", "--oneline", "--all"]);
    g.cmd("status", "clone", &["status", "--porcelain"]);
    g.cmd("ls-files", "clone", &["ls-files"]);
    g.cmd("cat-file", "clone", &["cat-file", "-p", "HEAD:f.txt"]);
    g.cmd("checkout", "clone", &["checkout", "greet"]);
    g.cmd("log", "clone", &["log", "--oneline"]);
    g.cmd("checkout", "clone", &["checkout", "main"]);
    g.cmd("ls-tree", "clone", &["ls-tree", "-r", "HEAD"]);
    g
}

/// epoch -> "YYYY-MM-DD HH:MM:SS" in UTC.
pub fn fmt_utc(epoch: i64) -> String {
    let days = epoch.div_euclid(86400);
    let secs = epoch.rem_euclid(86400);
    let (y, m, d) = mgit::dates::civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        y,
        m,
        d,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic() {
        let a = generate(50, 1000);
        let b = generate(50, 1000);
        assert_eq!(a, b);
    }

    #[test]
    fn all_classes_present() {
        let scs = generate(80, 1000);
        for c in CLASSES {
            assert!(scs.iter().any(|s| s.class == c), "class {} missing", c);
        }
    }

    #[test]
    fn fmt_utc_matches_known_date() {
        assert_eq!(fmt_utc(0), "1970-01-01 00:00:00");
        assert_eq!(fmt_utc(1732640000), "2024-11-26 16:53:20");
    }

    #[test]
    fn scenarios_have_steps() {
        for sc in generate(64, 1000) {
            assert!(!sc.steps.is_empty(), "{} empty", sc.id);
            assert!(sc.steps.iter().any(|s| matches!(s, Step::Cmd { .. })));
        }
    }
}
