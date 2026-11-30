//! Compute the applied-line echo from the same line-level diff as its counts.
//! The durable edit may include insertions or renames; no source byte ranges
//! are used to slice the modified text.

use super::edit_batch::BatchFileEdit;
use crate::cli::mcp::output::diff::{DiffOp, DiffResult};
use crate::edit::EditChange;

/// Final-file coordinates of changed rows, with deletions attached to the
/// next surviving line (or the last line at EOF). Empty files use line 1.
fn changed_line_range(diff: &DiffResult, final_text: &str) -> (usize, usize) {
    let line_count = final_text.lines().count().max(1);
    let mut changed = None::<(usize, usize)>;
    for hunk in &diff.hunks {
        let mut next = hunk.new_start.max(1);
        for line in &hunk.lines {
            let at = line.new_line.unwrap_or(next).min(line_count);
            if line.op != DiffOp::Context {
                let (first, last) = changed.get_or_insert((at, at));
                *first = (*first).min(at);
                *last = (*last).max(at);
            }
            if let Some(line) = line.new_line {
                next = line + 1;
            }
        }
    }
    changed.unwrap_or((1, 1))
}

/// The §4.3 one-line echo: `Applied: path:L802-828 (+27/-0) in fn name`.
/// Ranges are computed in FINAL-file coordinates (the modified text), and
/// the enclosing-function suffix appears only when the PDG can name one.
pub(crate) fn applied_lines(
    files: &[BatchFileEdit],
    pdg: Option<&crate::graph::pdg::ProgramDependenceGraph>,
) -> Vec<String> {
    files
        .iter()
        .filter(|f| f.modified != f.original)
        .map(|file| {
            let diff = crate::cli::mcp::output::compute_diff(
                &file.original,
                &file.modified,
                &file.display_path,
            );
            let (first_line, last_line) = changed_line_range(&diff, &file.modified);
            let enclosing = pdg.and_then(|graph| {
                let first_byte = file
                    .changes
                    .iter()
                    .filter_map(|c| match c {
                        EditChange::ReplaceText { start, .. } => Some(*start),
                        _ => None,
                    })
                    .min()?;
                graph
                    .nodes_in_file(&file.canonical_path.to_string_lossy())
                    .into_iter()
                    .filter_map(|nid| graph.get_node(nid))
                    .find(|node| node.byte_range.0 <= first_byte && first_byte < node.byte_range.1)
                    .map(|node| node.name.clone())
            });
            match enclosing {
                Some(name) => format!(
                    "Applied: {}:L{}-{} (+{}/-{}) in fn {name}",
                    file.display_path, first_line, last_line, diff.additions, diff.deletions
                ),
                None => format!(
                    "Applied: {}:L{}-{} (+{}/-{})",
                    file.display_path, first_line, last_line, diff.additions, diff.deletions
                ),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_applied_lines_insertion_at_multibyte_start_uses_real_diff_rows() {
        let original = "é\n";
        let changes = crate::cli::mcp::helpers::parse_edit_changes(
            &serde_json::json!([{
                "type": "replace_text", "start_byte": 0, "end_byte": 0, "new_text": "x"
            }]),
            Some(original),
        )
        .expect("explicit insertion parses");
        let modified = crate::cli::mcp::helpers::apply_changes_in_memory(original, &changes)
            .expect("insertion applies");
        assert_eq!(modified, "xé\n");
        let file = BatchFileEdit {
            canonical_path: PathBuf::from("/tmp/sample.rs"),
            display_path: "sample.rs".to_string(),
            original: original.to_string(),
            modified,
            changes,
        };
        assert_eq!(
            applied_lines(&[file], None),
            ["Applied: sample.rs:L1-1 (+1/-1)"]
        );
    }

    #[test]
    fn test_applied_range_reports_changed_rows_and_anchors_deletions() {
        use crate::cli::mcp::output::compute_diff;
        let rows = |before: &str, after: &str| {
            changed_line_range(&compute_diff(before, after, "sample.rs"), after)
        };
        assert_eq!(rows("a\nb\nc\nd\ne\n", "a\nx\nc\ny\ne\n"), (2, 4));
        assert_eq!(rows("a\nb\nc\n", "a\nc\n"), (2, 2));
        assert_eq!(rows("a\nb\nc\n", "a\nb\n"), (2, 2));
        assert_eq!(rows("a\n", ""), (1, 1));
    }

    /// The same defect end to end: descending caller order must still produce
    /// a char-boundary `Applied:` echo instead of panicking.
    #[test]
    fn test_applied_lines_descending_change_order_does_not_panic() {
        let original = "a b\n";
        let changes = crate::cli::mcp::helpers::parse_edit_changes(
            &serde_json::json!([
                { "type": "replace_text", "old_text": "b", "new_text": "é" },
                { "type": "replace_text", "old_text": "a", "new_text": "" }
            ]),
            Some(original),
        )
        .expect("changes must parse");
        let modified = crate::cli::mcp::helpers::apply_changes_in_memory(original, &changes)
            .expect("in-memory apply must succeed");
        assert_eq!(modified, " é\n");

        let file = BatchFileEdit {
            canonical_path: PathBuf::from("/tmp/z.rs"),
            display_path: "z.rs".to_string(),
            original: original.to_string(),
            modified,
            changes,
        };
        let out = applied_lines(&[file], None);
        assert_eq!(out.len(), 1, "one changed file must produce one echo line");
        assert!(
            out[0].contains("Applied: z.rs:L1-1 (+1/-1)"),
            "echo must report the final-file range, got: {}",
            out[0]
        );
    }

    /// THE regression: a multi-byte UTF-8 character introduced by an earlier
    /// replacement must not corrupt the `Applied:` echo or panic when a later
    /// change's ORIGINAL offset lands inside that character.
    #[test]
    fn test_applied_lines_multibyte_offset_no_panic() {
        let original = "a b\n";
        let changes = crate::cli::mcp::helpers::parse_edit_changes(
            &serde_json::json!([
                {
                    "type": "replace_text",
                    "old_text": "a",
                    "new_text": ""
                },
                {
                    "type": "replace_text",
                    "old_text": "b",
                    "new_text": "é"
                }
            ]),
            Some(original),
        )
        .expect("changes must parse");

        let modified = crate::cli::mcp::helpers::apply_changes_in_memory(original, &changes)
            .expect("in-memory apply must succeed");
        assert_eq!(modified, " é\n");

        let file = BatchFileEdit {
            canonical_path: PathBuf::from("/tmp/x.rs"),
            display_path: "x.rs".to_string(),
            original: original.to_string(),
            modified,
            changes,
        };
        let out = applied_lines(&[file], None);
        assert_eq!(out.len(), 1, "one changed file must produce one echo line");
        // Earlier deletion shifted the replacement left; both edits live on
        // line 1 of the final file with +1/-1.
        assert!(
            out[0].contains("Applied: x.rs:L1-1 (+1/-1)"),
            "echo must report the final-file range, got: {}",
            out[0]
        );
    }

    #[test]
    fn test_applied_lines_later_change_unaffected_by_earlier_growth() {
        let original = "ab cd\n";
        let changes = crate::cli::mcp::helpers::parse_edit_changes(
            &serde_json::json!([
                {
                    "type": "replace_text",
                    "old_text": "a",
                    "new_text": "é"
                },
                {
                    "type": "replace_text",
                    "old_text": "cd",
                    "new_text": "Z"
                }
            ]),
            Some(original),
        )
        .expect("changes must parse");

        let modified = crate::cli::mcp::helpers::apply_changes_in_memory(original, &changes)
            .expect("in-memory apply must succeed");
        assert_eq!(modified, "éb Z\n");

        let file = BatchFileEdit {
            canonical_path: PathBuf::from("/tmp/y.rs"),
            display_path: "y.rs".to_string(),
            original: original.to_string(),
            modified,
            changes,
        };
        // Must not panic and must not report the naive (wrong) line/range.
        let out = applied_lines(&[file], None);
        assert_eq!(out.len(), 1);
        assert!(
            out[0].contains("Applied: y.rs:L1-1 (+1/-1)"),
            "echo must use final-file coordinates, got: {}",
            out[0]
        );
    }
}
