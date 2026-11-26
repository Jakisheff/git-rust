//! Line diff (LCS), diff3 three-way merge, tree-level changes.

use crate::id::ObjectId;

/// Split into lines; a trailing newline does not produce an empty last line.
pub fn split_lines(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for &b in data {
        if b == b'\n' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(b);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn join_lines(lines: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for l in lines {
        out.extend_from_slice(l);
        out.push(b'\n');
    }
    out
}

/// LCS match map: for each index in `a`, the matched index in `b` (or None).
fn lcs_matches(a: &[Vec<u8>], b: &[Vec<u8>]) -> Vec<Option<usize>> {
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i][j + 1].max(dp[i + 1][j])
            };
        }
    }
    let mut out = vec![None; n];
    let mut i = 0usize;
    let mut j = 0usize;
    while i < n && j < m {
        if a[i] == b[j] {
            out[i] = Some(j);
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

pub enum MergeChunk {
    Lines(Vec<Vec<u8>>),
    Conflict {
        base: Vec<Vec<u8>>,
        ours: Vec<Vec<u8>>,
        theirs: Vec<Vec<u8>>,
    },
}

/// Three-way merge of line arrays (diff3). Regions changed on one side only
/// are taken; regions changed on both sides differently conflict.
pub fn diff3(base: &[Vec<u8>], ours: &[Vec<u8>], theirs: &[Vec<u8>]) -> Vec<MergeChunk> {
    let ma = lcs_matches(base, ours);
    let mb = lcs_matches(base, theirs);
    let mut out: Vec<MergeChunk> = Vec::new();
    let (mut i, mut j, mut k) = (0usize, 0usize, 0usize);
    loop {
        // Stable run: all three sequences aligned on matched base lines.
        while i < base.len() && ma[i] == Some(j) && mb[i] == Some(k) {
            push_lines(&mut out, vec![ours[j].clone()]);
            i += 1;
            j += 1;
            k += 1;
        }
        if i >= base.len() && j >= ours.len() && k >= theirs.len() {
            break;
        }
        // Find where realignment is possible: a base line matched in both.
        let mut i2 = i;
        while i2 < base.len() && !(ma[i2].is_some() && mb[i2].is_some()) {
            i2 += 1;
        }
        let b_end = i2;
        let o_end = if i2 < base.len() {
            ma[i2].unwrap().max(j).min(ours.len())
        } else {
            ours.len()
        };
        let t_end = if i2 < base.len() {
            mb[i2].unwrap().max(k).min(theirs.len())
        } else {
            theirs.len()
        };
        let b_chunk = if i < b_end { base[i..b_end].to_vec() } else { vec![] };
        let o_chunk = if j < o_end { ours[j..o_end].to_vec() } else { vec![] };
        let t_chunk = if k < t_end { theirs[k..t_end].to_vec() } else { vec![] };
        if o_chunk == t_chunk {
            push_lines(&mut out, o_chunk);
        } else if o_chunk == b_chunk {
            push_lines(&mut out, t_chunk);
        } else if t_chunk == b_chunk {
            push_lines(&mut out, o_chunk);
        } else {
            out.push(MergeChunk::Conflict {
                base: b_chunk,
                ours: o_chunk,
                theirs: t_chunk,
            });
        }
        i = b_end;
        j = o_end;
        k = t_end;
    }
    out
}

fn push_lines(out: &mut Vec<MergeChunk>, lines: Vec<Vec<u8>>) {
    if lines.is_empty() {
        return;
    }
    if let Some(MergeChunk::Lines(prev)) = out.last_mut() {
        prev.extend(lines);
    } else {
        out.push(MergeChunk::Lines(lines));
    }
}

pub fn has_conflict(chunks: &[MergeChunk]) -> bool {
    chunks
        .iter()
        .any(|c| matches!(c, MergeChunk::Conflict { .. }))
}

/// Render merged chunks; conflicts get git-style markers.
pub fn render_merge(chunks: &[MergeChunk], ours_label: &str, theirs_label: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for c in chunks {
        match c {
            MergeChunk::Lines(lines) => {
                for l in lines {
                    out.extend_from_slice(l);
                    out.push(b'\n');
                }
            }
            MergeChunk::Conflict { ours, theirs, .. } => {
                out.extend_from_slice(format!("<<<<<<< {}\n", ours_label).as_bytes());
                for l in ours {
                    out.extend_from_slice(l);
                    out.push(b'\n');
                }
                out.extend_from_slice(b"=======\n");
                for l in theirs {
                    out.extend_from_slice(l);
                    out.push(b'\n');
                }
                out.extend_from_slice(format!(">>>>>>> {}\n", theirs_label).as_bytes());
            }
        }
    }
    out
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum Change {
    Added,
    Deleted,
    Modified,
}

/// Compare two flattened, path-sorted trees.
pub fn flat_changes(
    old: &[(Vec<u8>, u32, ObjectId)],
    new: &[(Vec<u8>, u32, ObjectId)],
) -> Vec<(Vec<u8>, Change)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < old.len() || j < new.len() {
        match (old.get(i), new.get(j)) {
            (Some((p, m, id)), Some((q, m2, id2))) => match p.cmp(q) {
                std::cmp::Ordering::Equal => {
                    if m != m2 || id != id2 {
                        out.push((p.clone(), Change::Modified));
                    }
                    i += 1;
                    j += 1;
                }
                std::cmp::Ordering::Less => {
                    out.push((p.clone(), Change::Deleted));
                    i += 1;
                }
                std::cmp::Ordering::Greater => {
                    out.push((q.clone(), Change::Added));
                    j += 1;
                }
            },
            (Some((p, ..)), None) => {
                out.push((p.clone(), Change::Deleted));
                i += 1;
            }
            (None, Some((q, ..))) => {
                out.push((q.clone(), Change::Added));
                j += 1;
            }
            (None, None) => break,
        }
    }
    out
}

/// Simple unified-ish line diff for display: (-|+|space, line) entries.
pub fn unified(base: &[u8], other: &[u8]) -> Vec<(char, Vec<u8>)> {
    let a = split_lines(base);
    let b = split_lines(other);
    let m = lcs_matches(&a, &b);
    let mut out = Vec::new();
    let mut j = 0usize;
    for (i, line) in a.iter().enumerate() {
        match m[i] {
            Some(x) => {
                while j < x {
                    out.push(('+', b[j].clone()));
                    j += 1;
                }
                out.push((' ', line.clone()));
                j = x + 1;
            }
            None => out.push(('-', line.clone())),
        }
    }
    while j < b.len() {
        out.push(('+', b[j].clone()));
        j += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(data: &str) -> Vec<Vec<u8>> {
        split_lines(data.as_bytes())
    }

    #[test]
    fn split_and_join() {
        let data = b"a\nb\n";
        let lines = split_lines(data);
        assert_eq!(lines, vec![b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(join_lines(&lines), data.to_vec());
    }

    #[test]
    fn no_trailing_newline() {
        let lines = split_lines(b"a\nb");
        assert_eq!(lines, vec![b"a".to_vec(), b"b".to_vec()]);
    }

    #[test]
    fn merge_take_theirs() {
        // only theirs changed
        let chunks = diff3(&l("a\nb\n"), &l("a\nb\n"), &l("a\nB\n"));
        assert!(!has_conflict(&chunks));
        assert_eq!(render_merge(&chunks, "HEAD", "theirs"), b"a\nB\n".to_vec());
    }

    #[test]
    fn merge_take_ours() {
        let chunks = diff3(&l("a\nb\n"), &l("a\nB\n"), &l("a\nb\n"));
        assert!(!has_conflict(&chunks));
        assert_eq!(render_merge(&chunks, "HEAD", "theirs"), b"a\nB\n".to_vec());
    }

    #[test]
    fn merge_same_change_both_sides() {
        let chunks = diff3(&l("a\nb\n"), &l("a\nB\n"), &l("a\nB\n"));
        assert!(!has_conflict(&chunks));
        assert_eq!(render_merge(&chunks, "HEAD", "theirs"), b"a\nB\n".to_vec());
    }

    #[test]
    fn merge_conflict() {
        let chunks = diff3(&l("a\nb\nc\n"), &l("a\nX\nc\n"), &l("a\nY\nc\n"));
        assert!(has_conflict(&chunks));
        let out = render_merge(&chunks, "HEAD", "side");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("<<<<<<< HEAD\nX\n=======\nY\n>>>>>>> side\n"));
        assert!(text.starts_with("a\n"));
        assert!(text.ends_with("c\n"));
    }

    #[test]
    fn merge_insertions_both() {
        // ours added a line, theirs added a different line in same spot
        let chunks = diff3(&l("m\n"), &l("A\nm\n"), &l("B\nm\n"));
        assert!(has_conflict(&chunks));
    }

    #[test]
    fn merge_disjoint_insertions() {
        // ours added before, theirs added after the same base line
        let chunks = diff3(&l("m\n"), &l("A\nm\n"), &l("m\nZ\n"));
        assert!(!has_conflict(&chunks));
        assert_eq!(render_merge(&chunks, "H", "T"), b"A\nm\nZ\n".to_vec());
    }

    #[test]
    fn merge_delete_vs_keep() {
        // theirs deleted a line ours kept
        let chunks = diff3(&l("a\nb\nc\n"), &l("a\nb\nc\n"), &l("a\nc\n"));
        assert!(!has_conflict(&chunks));
        assert_eq!(render_merge(&chunks, "H", "T"), b"a\nc\n".to_vec());
    }

    #[test]
    fn unified_basic() {
        let out = unified(b"a\nb\n", b"a\nB\n");
        assert_eq!(
            out,
            vec![
                (' ', b"a".to_vec()),
                ('-', b"b".to_vec()),
                ('+', b"B".to_vec()),
            ]
        );
    }
}
