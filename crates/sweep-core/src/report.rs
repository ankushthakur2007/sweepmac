//! Pure page logic behind the shell's module pages: turning scan and clean
//! results into the status line and the item list. Lives here (not in
//! sweep-shell) so it is unit-tested on any OS; the shell only renders.
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use crate::{fmt_bytes, ignore, CleanResult, JunkItem, ScanStatus};

/// Drop items the user has put on the ignore list.
pub fn drop_ignored(items: Vec<JunkItem>, ignored: &HashSet<String>) -> Vec<JunkItem> {
    items
        .into_iter()
        .filter(|i| !ignore::is_ignored(&i.path, ignored))
        .collect()
}

/// Status line for a scan that finished (`items` already filtered).
pub fn done_status(status: ScanStatus, items: &[JunkItem]) -> String {
    let total: u64 = items.iter().map(|i| i.size).sum();
    match status {
        ScanStatus::Complete => {
            if items.is_empty() {
                "Scan complete — nothing found.".into()
            } else {
                format!("Found {} items ({})", items.len(), fmt_bytes(total))
            }
        }
        ScanStatus::CompleteWithWarnings => {
            let found = if items.is_empty() {
                String::new()
            } else {
                format!("Found {} items ({}) · ", items.len(), fmt_bytes(total))
            };
            format!("{found}Complete with warnings")
        }
        ScanStatus::LimitedByPermissions => "Limited by permissions".into(),
        ScanStatus::Cancelled => "Cancelled".into(),
        ScanStatus::Failed => "Failed".into(),
    }
}

/// Status line for a scan that stopped early with `reason`, keeping `n` items.
pub fn incomplete_status(reason: &str, n: usize) -> String {
    let lower = reason.to_lowercase();
    if lower.contains("cancelled") {
        "Cancelled".into()
    } else if lower.contains("permission") {
        "Limited by permissions".into()
    } else if n == 0 {
        format!("Failed: {reason}")
    } else {
        format!("{n} found, but scan incomplete: {reason}")
    }
}

/// Append one scanner's incomplete reason to the running reason.
pub fn join_reason(prev: Option<String>, reason: String) -> String {
    match prev {
        Some(prev) => format!("{prev}; {reason}"),
        None => reason,
    }
}

/// A run counts as cancelled if the flag is set or any scanner said so.
pub fn run_cancelled(cancel_flag: bool, reason: Option<&str>) -> bool {
    cancel_flag
        || reason
            .map(|r| r.to_lowercase().contains("cancelled"))
            .unwrap_or(false)
}

/// Overall status of a multi-scanner run.
pub fn run_status(cancelled: bool, reason: Option<&str>, permission_errors: u64) -> ScanStatus {
    if cancelled {
        ScanStatus::Cancelled
    } else if let Some(reason) = reason {
        if reason.to_lowercase().contains("permission") {
            ScanStatus::LimitedByPermissions
        } else {
            ScanStatus::Failed
        }
    } else if permission_errors > 0 {
        ScanStatus::CompleteWithWarnings
    } else {
        ScanStatus::Complete
    }
}

/// Apply a finished clean to the page's list and return its status line.
/// Rows that failed to move stay listed; everything else is cleared.
pub fn apply_clean_result(items: &mut Vec<JunkItem>, r: &CleanResult) -> String {
    if r.failed.is_empty() {
        let status = if r.errors.is_empty() {
            "Moved to Trash. Undo from the Trash if needed.".into()
        } else {
            format!(
                "Finished with {} errors — press Scan to refresh.",
                r.errors.len()
            )
        };
        items.clear();
        status
    } else {
        items.retain(|i| r.failed.contains(&i.path));
        format!(
            "Finished with {} errors — press Scan to refresh.",
            r.errors.len()
        )
    }
}

/// Items the user ticked, in list order.
pub fn selected(items: &[JunkItem]) -> Vec<JunkItem> {
    items.iter().filter(|i| i.selected).cloned().collect()
}

/// Pre-clean snapshot rows for `items`.
pub fn snapshot_rows(items: &[JunkItem]) -> Vec<(PathBuf, u64, String)> {
    items
        .iter()
        .map(|i| (i.path.clone(), i.size, i.category.clone()))
        .collect()
}

/// Bytes currently selected.
pub fn selected_bytes(items: &[JunkItem]) -> u64 {
    items.iter().filter(|i| i.selected).map(|i| i.size).sum()
}

/// "All": tick every selectable row (never force-select a locked row).
pub fn select_all(items: &mut [JunkItem]) {
    for i in items {
        if i.selectable {
            i.selected = true;
        }
    }
}

/// "None": untick every row.
pub fn select_none(items: &mut [JunkItem]) {
    for i in items {
        i.selected = false;
    }
}

/// Row indices grouped by category, categories sorted by name.
pub fn group_by_category(items: &[JunkItem]) -> BTreeMap<String, Vec<usize>> {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, item) in items.iter().enumerate() {
        groups.entry(item.category.clone()).or_default().push(idx);
    }
    groups
}

/// Remove rows by index (any order, duplicates and out-of-range ignored).
pub fn remove_rows(items: &mut Vec<JunkItem>, mut idxs: Vec<usize>) {
    idxs.sort_unstable();
    idxs.dedup();
    for &k in idxs.iter().rev() {
        if k < items.len() {
            items.remove(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(p: &str, size: u64, cat: &str) -> JunkItem {
        JunkItem::new(PathBuf::from(p), size, cat)
    }

    #[test]
    fn drop_ignored_filters_exact_and_children() {
        let ignored: HashSet<String> = ["/keep".to_string()].into_iter().collect();
        let out = drop_ignored(
            vec![
                item("/keep", 1, "c"),
                item("/keep/x", 1, "c"),
                item("/keeper", 1, "c"),
            ],
            &ignored,
        );
        let paths: Vec<_> = out.iter().map(|i| i.path.to_str().unwrap()).collect();
        assert_eq!(paths, vec!["/keeper"]);
    }

    #[test]
    fn done_status_texts() {
        let two = vec![item("/a", 1024, "c"), item("/b", 1024, "c")];
        assert_eq!(
            done_status(ScanStatus::Complete, &[]),
            "Scan complete — nothing found."
        );
        assert_eq!(
            done_status(ScanStatus::Complete, &two),
            "Found 2 items (2.0 KB)"
        );
        assert_eq!(
            done_status(ScanStatus::CompleteWithWarnings, &two),
            "Found 2 items (2.0 KB) · Complete with warnings"
        );
        assert_eq!(
            done_status(ScanStatus::CompleteWithWarnings, &[]),
            "Complete with warnings"
        );
        assert_eq!(
            done_status(ScanStatus::LimitedByPermissions, &two),
            "Limited by permissions"
        );
        assert_eq!(done_status(ScanStatus::Cancelled, &two), "Cancelled");
        assert_eq!(done_status(ScanStatus::Failed, &two), "Failed");
    }

    #[test]
    fn incomplete_status_texts() {
        assert_eq!(incomplete_status("User CANCELLED", 3), "Cancelled");
        assert_eq!(
            incomplete_status("Permission denied: ~/Library", 3),
            "Limited by permissions"
        );
        assert_eq!(incomplete_status("clamd down", 0), "Failed: clamd down");
        assert_eq!(
            incomplete_status("clamd down", 4),
            "4 found, but scan incomplete: clamd down"
        );
        // Cancel wins over permission when both appear.
        assert_eq!(
            incomplete_status("permission denied; Cancelled", 1),
            "Cancelled"
        );
    }

    #[test]
    fn join_reason_chains() {
        let r = join_reason(None, "a".into());
        assert_eq!(r, "a");
        assert_eq!(join_reason(Some(r), "b".into()), "a; b");
    }

    #[test]
    fn run_cancelled_from_flag_or_reason() {
        assert!(run_cancelled(true, None));
        assert!(run_cancelled(false, Some("x; Cancelled")));
        assert!(!run_cancelled(false, Some("permission denied")));
        assert!(!run_cancelled(false, None));
    }

    #[test]
    fn run_status_precedence() {
        assert_eq!(
            run_status(true, Some("permission"), 1),
            ScanStatus::Cancelled
        );
        assert_eq!(
            run_status(false, Some("Permission denied"), 1),
            ScanStatus::LimitedByPermissions
        );
        assert_eq!(run_status(false, Some("io error"), 0), ScanStatus::Failed);
        assert_eq!(run_status(false, None, 2), ScanStatus::CompleteWithWarnings);
        assert_eq!(run_status(false, None, 0), ScanStatus::Complete);
    }

    #[test]
    fn clean_all_moved_clears_list() {
        let mut items = vec![item("/a", 1, "c"), item("/b", 1, "c")];
        let s = apply_clean_result(&mut items, &CleanResult::default());
        assert_eq!(s, "Moved to Trash. Undo from the Trash if needed.");
        assert!(items.is_empty());
    }

    #[test]
    fn clean_errors_without_failed_rows_still_clears() {
        let mut items = vec![item("/a", 1, "c")];
        let r = CleanResult {
            errors: vec!["x".into()],
            ..Default::default()
        };
        assert_eq!(
            apply_clean_result(&mut items, &r),
            "Finished with 1 errors — press Scan to refresh."
        );
        assert!(items.is_empty());
    }

    #[test]
    fn clean_partial_keeps_only_failed_rows() {
        let mut items = vec![item("/a", 1, "c"), item("/b", 2, "c"), item("/c", 3, "c")];
        let r = CleanResult {
            removed: 1,
            errors: vec!["/b: busy".into(), "/c: busy".into()],
            failed: vec![PathBuf::from("/c"), PathBuf::from("/b")],
            ..Default::default()
        };
        let s = apply_clean_result(&mut items, &r);
        assert_eq!(s, "Finished with 2 errors — press Scan to refresh.");
        let left: Vec<_> = items.iter().map(|i| i.path.to_str().unwrap()).collect();
        assert_eq!(left, vec!["/b", "/c"], "list order kept");
    }

    #[test]
    fn only_selected_rows_are_cleaned_and_snapshotted() {
        let mut items = vec![item("/a", 1, "x"), item("/b", 2, "y"), item("/c", 3, "z")];
        items[1].selected = false;
        let sel = selected(&items);
        assert_eq!(sel.len(), 2);
        assert_eq!(selected_bytes(&items), 4);
        assert_eq!(
            snapshot_rows(&sel),
            vec![
                (PathBuf::from("/a"), 1, "x".to_string()),
                (PathBuf::from("/c"), 3, "z".to_string())
            ]
        );
    }

    #[test]
    fn select_all_skips_locked_rows_and_none_clears() {
        let mut items = vec![item("/a", 1, "c"), item("/b", 1, "c")];
        items[0].selected = false;
        items[1].selected = false;
        items[1].selectable = false;
        select_all(&mut items);
        assert!(items[0].selected);
        assert!(!items[1].selected, "locked row is never selected by All");
        select_none(&mut items);
        assert!(items.iter().all(|i| !i.selected));
        assert_eq!(selected_bytes(&items), 0);
    }

    #[test]
    fn group_by_category_sorted_with_indices() {
        let items = vec![item("/1", 1, "b"), item("/2", 1, "a"), item("/3", 1, "b")];
        let g = group_by_category(&items);
        let keys: Vec<_> = g.keys().cloned().collect();
        assert_eq!(keys, vec!["a", "b"]);
        assert_eq!(g["b"], vec![0, 2]);
        assert!(group_by_category(&[]).is_empty());
    }

    #[test]
    fn remove_rows_handles_order_dupes_and_range() {
        let mut items = vec![
            item("/0", 1, "c"),
            item("/1", 1, "c"),
            item("/2", 1, "c"),
            item("/3", 1, "c"),
        ];
        remove_rows(&mut items, vec![2, 0, 2, 99]);
        let left: Vec<_> = items.iter().map(|i| i.path.to_str().unwrap()).collect();
        assert_eq!(left, vec!["/1", "/3"]);
    }
}
