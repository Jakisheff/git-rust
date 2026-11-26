# mgit: a miniature git in Rust

This repo is a ground-up rewrite of [Jakisheff/git](https://github.com/Jakisheff/git)
in Rust. The original project is a set of Git exercises (hello / cloned_hello /
hello.git plus documentation); this rewrite replaces the tool those exercises
trained on: instead of *using* git, you get a working git engine of your own.

`mgit` speaks the real on-disk git format. A repository it creates passes
`git fsck --strict`; `git log`, `git status` and `git cat-file` read it as if
it were made by git itself. In the other direction, `mgit` reads repositories
built by real git, including packfiles with delta chains.

## What is implemented

- **Objects**: blob, tree, commit, tag. Loose objects (zlib), plus a
  read-only packfile implementation (idx v2, ofs/ref deltas).
- **Index**: the v2 binary staging format with conflict stages, byte-for-byte
  compatible with git.
- **Refs**: loose refs, packed-refs, HEAD symrefs, reflogs.
- **Revisions**: `HEAD`, branches, tags, full and short hashes, `^`, `~N`,
  `^{tree}`, `rev:path`.
- **Commands**: `init`, `add`, `commit` (incl. `--amend`, merge commits),
  `log` (`--oneline`, `-N`, `--all`, `--graph`, `--since`, `--pretty=format:`,
  `--date=short`, `--decorate`), `status` (long and `--porcelain`),
  `branch` (list, create, `-m`), `tag` (lightweight, `-d`), `checkout`
  (branch switch, detach, `-b`, `--`, `--ours`/`--theirs`, DWIM from
  remote-tracking branches), `reset` (soft/mixed/hard, path resets),
  `revert`, `merge` (fast-forward, 3-way, conflicts with markers and
  index stages), `rebase` (with `--continue`), `mv`, `rm`, `diff`,
  `reflog`, `gc`, plus the local remote set: `clone` (incl. `--bare`),
  `remote`, `fetch`, `pull`, `push`.
- **Merge engine**: diff3 three-way line merge built on an LCS diff;
  tree-level merge with modify/delete and both-added conflicts.

## Build and test

```
cargo build
cargo test
```

The integration tests replay the exercise flow from the original project's
`documentation.md` (sections 1-11: commits, history, tags, reverts, amend,
branching, merge conflicts, rebase, clone, bare repositories, push/pull)
and verify every stage with the real `git` binary.

## Replay the original exercises

```
bash exercises/replay.sh
```

The script walks all eleven sections of the original documentation with
`mgit` in a sandbox, then checks the result with real git:

- `git fsck --strict` passes in hello, cloned_hello and the bare hello.git,
- `mgit log --oneline --all` equals `git log --oneline --all`,
- `mgit status --porcelain` equals `git status --porcelain`.

To keep the sandbox, run with `REPLAY_ROOT=<dir>`.

## The parity harness (agent-native verification)

`harness/` is a differential testing loop modeled on Anthropic's API-to-Rust
migration write-up, rebuilt for agents: no human steps inside the loop, all
gates are machine-checked, people only decide "bug or deliberate difference"
and approve memory rules.

```
cargo build --workspace
harness generate --count 1000            # seeded scenario corpus (JSONL)
harness run --gate                        # 1000 scenarios vs real git
harness mutants                           # 21 planted bugs, kill-rate 100%
harness matrix                            # parity matrix, all commands green
harness minimize --scenario s00042        # ddmin reduction of a divergence
```

How it works:

- **Deterministic sandboxes.** Every scenario runs twice for both binaries
  with fixed dates (stepping 60 s per command), fixed identity, `LC_ALL=C`,
  and a fixed umask. The same scenario must produce byte-identical object
  hashes on replay; this invariant is checked for all 1000 scenarios.
- **Traffic instead of production.** A grammar generates 8 classes of
  scenarios (linear, branches, rebase, unborn, detached, gc+reflog, remote,
  packed-from-git) with seeds; the corpus is a persistent dataset.
- **Layered oracle, all through real git plumbing:** refs
  (`for-each-ref`), worktree state (`status --porcelain`), history
  (`log --oneline --all`), integrity (`fsck --strict`), reachable objects
  (`rev-list --objects --all`), index (`ls-files -s`), reflog
  (`log -g --format=%H`), plus exit codes and whitelisted text output.
- **Fingerprints.** Each divergence is recorded without raw text (command,
  layer, first divergent line); one bug clusters into one fingerprint.
- **Mutation-checked verifier.** 21 source patches deliberately break mgit
  (tree sort order, index padding, delta varints, reflog mirroring, gc
  pruning...). The oracle must kill every single one; each survivor
  exposed a hole in the corpus or the probe, never an mgit bug.

Current state: the 1000-scenario corpus runs with zero divergences and
zero determinism failures; mutation kill-rate 21/21. Memory rules distilled
from every fixed divergence live in `AGENTS.md`.

## Verification approach

Interop is the acceptance test. Anything mgit writes, git must accept;
anything git writes (loose or packed), mgit must read. The unit tests cover
format details (tree sorting, index alignment, delta application, calendar
math); the integration tests and replay script cover behavior end to end.

## Limitations (by design, for now)

- Local transport only: `clone`/`fetch`/`push` work with filesystem paths.
- No packfile *writing*: `gc` prunes unreachable loose objects but does not
  repack; `gc --prune=now` is the only mode.
- No annotated tags, submodules, symlinks-in-index edge cases, `.gitignore`,
  worktrees, or `~{N}` reflog syntax.
- `log --graph` draws a simplified lane graph: topology matches git, the
  connecting glyphs are less fancy.
- Merge commits are skipped by `rebase` (git's default linearization).

## Layout

```
src/
  id.rs object.rs odb.rs pack.rs    object database and formats
  index.rs                          v2 staging format
  refs.rs                           refs, HEAD, reflogs
  config.rs                         minimal INI + identity
  walk.rs treebuild.rs              revision resolution, traversal, trees
  diff.rs merge.rs                  LCS diff, diff3, tree merge
  worktree.rs                       file operations, checkout, status
  commands/                         one file per command family
tests/exercises.rs                  E2E replay verified with real git
exercises/replay.sh                 the documentation.md flow as a script
```
