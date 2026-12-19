//! Bounded line-level unified diff formatting shared by Codex and ACP backends.

use crate::LineChanges;

const CONTEXT: usize = 3;
const MAX_LCS_CELLS: usize = 200_000;

/// Returns whether `patch` already starts with a unified diff header.
pub(crate) fn is_unified_diff(patch: &str) -> bool {
    let trimmed = patch.trim_start_matches(['\r', '\n']);
    trimmed.starts_with("@@ ") || trimmed.starts_with("--- ") || trimmed.starts_with("diff --git ")
}

/// Formats a newly added file body as a unified diff hunk.
pub(crate) fn format_added(text: &str) -> String {
    let lines: Vec<&str> = split_lines(text);
    if lines.is_empty() {
        return String::new();
    }
    let mut out = format!("@@ -0,0 +1,{} @@\n", lines.len());
    for line in lines {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Formats a deleted file body as a unified diff hunk.
pub(crate) fn format_deleted(text: &str) -> String {
    let lines: Vec<&str> = split_lines(text);
    if lines.is_empty() {
        return String::new();
    }
    let mut out = format!("@@ -1,{} +0,0 @@\n", lines.len());
    for line in lines {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Computes a bounded unified diff and added/removed line counts between `old` and `new`.
pub(crate) fn unified_diff(old: &str, new: &str) -> (String, LineChanges) {
    if old == new {
        return (String::new(), LineChanges::default());
    }
    if old.is_empty() {
        let count = split_lines(new).len();
        return (
            format_added(new),
            LineChanges {
                added: count,
                removed: 0,
            },
        );
    }
    if new.is_empty() {
        let count = split_lines(old).len();
        return (
            format_deleted(old),
            LineChanges {
                added: 0,
                removed: count,
            },
        );
    }
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let ops = diff_ops(&old_lines, &new_lines);
    let mut stat = LineChanges::default();
    for op in &ops {
        match op {
            Op::Equal(_, _) => {}
            Op::Delete(_) => stat.removed += 1,
            Op::Insert(_) => stat.added += 1,
        }
    }
    let patch = format_hunks(&ops, &old_lines, &new_lines);
    (patch, stat)
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.lines().collect()
}

#[derive(Clone, Copy)]
enum Op {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

fn diff_ops(old: &[&str], new: &[&str]) -> Vec<Op> {
    let mut prefix = 0usize;
    let max_prefix = old.len().min(new.len());
    while prefix < max_prefix && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    let max_suffix = (old.len() - prefix).min(new.len() - prefix);
    while suffix < max_suffix && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix] {
        suffix += 1;
    }
    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];

    let mut ops = Vec::with_capacity(old.len().max(new.len()));
    for i in 0..prefix {
        ops.push(Op::Equal(i, i));
    }

    if !old_mid.is_empty() && !new_mid.is_empty() {
        let rows = old_mid.len();
        let cols = new_mid.len();
        if rows.saturating_mul(cols) <= MAX_LCS_CELLS {
            let stride = cols + 1;
            let mut dp = vec![0u32; (rows + 1) * stride];
            for i in (0..rows).rev() {
                for j in (0..cols).rev() {
                    dp[i * stride + j] = if old_mid[i] == new_mid[j] {
                        dp[(i + 1) * stride + j + 1] + 1
                    } else {
                        dp[(i + 1) * stride + j].max(dp[i * stride + j + 1])
                    };
                }
            }
            let (mut i, mut j) = (0usize, 0usize);
            while i < rows && j < cols {
                if old_mid[i] == new_mid[j] {
                    ops.push(Op::Equal(prefix + i, prefix + j));
                    i += 1;
                    j += 1;
                } else if dp[(i + 1) * stride + j] >= dp[i * stride + j + 1] {
                    ops.push(Op::Delete(prefix + i));
                    i += 1;
                } else {
                    ops.push(Op::Insert(prefix + j));
                    j += 1;
                }
            }
            while i < rows {
                ops.push(Op::Delete(prefix + i));
                i += 1;
            }
            while j < cols {
                ops.push(Op::Insert(prefix + j));
                j += 1;
            }
        } else {
            for i in 0..rows {
                ops.push(Op::Delete(prefix + i));
            }
            for j in 0..cols {
                ops.push(Op::Insert(prefix + j));
            }
        }
    } else {
        for i in 0..old_mid.len() {
            ops.push(Op::Delete(prefix + i));
        }
        for j in 0..new_mid.len() {
            ops.push(Op::Insert(prefix + j));
        }
    }

    let old_tail = old.len() - suffix;
    let new_tail = new.len() - suffix;
    for k in 0..suffix {
        ops.push(Op::Equal(old_tail + k, new_tail + k));
    }
    ops
}

fn format_hunks(ops: &[Op], old: &[&str], new: &[&str]) -> String {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, op) in ops.iter().enumerate() {
        if matches!(op, Op::Equal(_, _)) {
            continue;
        }
        let start = idx.saturating_sub(CONTEXT);
        let end = (idx + CONTEXT + 1).min(ops.len());
        if let Some((_, last_end)) = ranges.last_mut()
            && start <= *last_end
        {
            *last_end = end.max(*last_end);
        } else {
            ranges.push((start, end));
        }
    }

    let mut out = String::new();
    for (start, end) in ranges {
        let slice = &ops[start..end];
        let old_count = slice
            .iter()
            .filter(|op| matches!(op, Op::Equal(_, _) | Op::Delete(_)))
            .count();
        let new_count = slice
            .iter()
            .filter(|op| matches!(op, Op::Equal(_, _) | Op::Insert(_)))
            .count();
        let old_start = slice
            .iter()
            .find_map(|op| match *op {
                Op::Equal(o, _) | Op::Delete(o) => Some(o + 1),
                Op::Insert(_) => None,
            })
            .unwrap_or(usize::from(old_count != 0));
        let new_start = slice
            .iter()
            .find_map(|op| match *op {
                Op::Equal(_, n) | Op::Insert(n) => Some(n + 1),
                Op::Delete(_) => None,
            })
            .unwrap_or(usize::from(new_count != 0));

        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for op in slice {
            match *op {
                Op::Equal(o, _) => {
                    out.push(' ');
                    out.push_str(old[o]);
                    out.push('\n');
                }
                Op::Delete(o) => {
                    out.push('-');
                    out.push_str(old[o]);
                    out.push('\n');
                }
                Op::Insert(n) => {
                    out.push('+');
                    out.push_str(new[n]);
                    out.push('\n');
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_diff_formats_context_add_and_delete() {
        let old = "a\nb\nc\nd\ne\nf\n";
        let new = "a\nb\nC\nd\ne\nf\ng\n";
        let (patch, stat) = unified_diff(old, new);
        assert_eq!(
            stat,
            LineChanges {
                added: 2,
                removed: 1
            }
        );
        assert!(patch.contains("@@ -1,6 +1,7 @@\n"));
        assert!(patch.contains("-c\n"));
        assert!(patch.contains("+C\n"));
        assert!(patch.contains("+g\n"));
    }

    #[test]
    fn format_added_and_deleted_wrap_raw_file_contents() {
        assert_eq!(format_added("one\ntwo\n"), "@@ -0,0 +1,2 @@\n+one\n+two\n");
        assert_eq!(format_deleted("old\n"), "@@ -1,1 +0,0 @@\n-old\n");
        assert_eq!(format_added(""), "");
    }
}
