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
