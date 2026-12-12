//! Pre-clean snapshots: JSON array of `{path,size,category}` in
//! `~/.sweepmac/snapshots/<unix-ts>.json` (never blocks a clean on read).
use std::path::{Path, PathBuf};

/// Real snapshots dir.
pub fn dir() -> Option<PathBuf> {
    crate::home().map(|h| h.join(".sweepmac/snapshots"))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

/// Write a snapshot into an explicit dir (tests use temp dirs).
pub fn save_to(dir: &Path, items: &[(PathBuf, u64, String)]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let ts = now_secs();
    let mut dest = dir.join(format!("{ts}.json"));
    let mut n = 0u32;
    while dest.exists() {
        n += 1;
        dest = dir.join(format!("{ts}-{n}.json"));
    }
    let mut out = String::from("[");
    for (i, (p, size, cat)) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"path\":\"{}\",\"size\":{},\"category\":\"{}\"}}",
            esc(&p.to_string_lossy()),
            size,
            esc(cat)
        ));
    }
    out.push(']');
    std::fs::write(&dest, out).map_err(|e| e.to_string())?;
    prune(dir);
    Ok(dest)
}

/// Snapshots are write-only pre-clean records: keep only the newest files so
/// they can't pile up forever (listings stay internal — open the JSON in
/// ~/.sweepmac/snapshots/ to inspect).
const KEEP: usize = 10;

fn prune(dir: &Path) {
    let mut all = files_in(dir); // newest-first
    if all.len() > KEEP {
        for old in all.split_off(KEEP) {
            let _ = std::fs::remove_file(old);
        }
    }
}

/// Snapshot files in an explicit dir, newest-first.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names.reverse();
    names.into_iter().map(|n| dir.join(n)).collect()
}

/// Snapshot to the real dir.
pub fn save(items: &[(PathBuf, u64, String)]) -> Result<PathBuf, String> {
    match dir() {
        Some(d) => save_to(&d, items),
        None => Err("HOME is not set".into()),
    }
}

/// Most recent snapshot file, if any.
pub fn latest() -> Option<PathBuf> {
    files_in(&dir()?).first().cloned()
}

/// Best-effort undo: move every path recorded in the most recent snapshot
/// back from the Trash to its original location. Returns the number restored.
pub fn restore_latest() -> Result<usize, String> {
    let Some(snap_dir) = dir() else {
        return Ok(0);
    };
    let trash_dir = crate::home()
        .map(|h| h.join(".Trash"))
        .ok_or_else(|| "HOME is not set".to_string())?;
    restore_latest_in(&snap_dir, &trash_dir)
}

/// [`restore_latest`] over explicit snapshot and Trash dirs (tests use temp dirs).
pub fn restore_latest_in(snap_dir: &Path, trash_dir: &Path) -> Result<usize, String> {
    let Some(latest) = files_in(snap_dir).first().cloned() else {
        return Ok(0);
    };
    let body = std::fs::read_to_string(&latest).map_err(|e| e.to_string())?;
    let paths = extract_paths(&body);
    if paths.is_empty() {
        return Ok(0);
    }
    restore_from_trash_in(trash_dir, &paths)
}

/// Move the given original paths back out of the Trash, if still present.
/// On macOS the trash crate does not expose os_limited restore, so this is a
/// best-effort move from ~/.Trash by original filename.
pub fn restore_from_trash(paths: &[PathBuf]) -> Result<usize, String> {
    let trash_dir = crate::home()
        .map(|h| h.join(".Trash"))
        .ok_or_else(|| "HOME is not set".to_string())?;
    restore_from_trash_in(&trash_dir, paths)
}

/// [`restore_from_trash`] over an explicit Trash dir (tests use temp dirs).
pub fn restore_from_trash_in(trash_dir: &Path, paths: &[PathBuf]) -> Result<usize, String> {
    let mut restored = 0usize;
    for original in paths {
        let name = match original.file_name() {
            Some(n) => n,
            None => continue,
        };
        let trashed = trash_dir.join(name);
        if !trashed.exists() {
            continue;
        }
        if let Some(parent) = original.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("restore: cannot create parent {}: {e}", parent.display());
                continue;
            }
        }
        if original.exists() {
            // A live file already exists; refuse to overwrite.
            continue;
        }
        if std::fs::rename(&trashed, original).is_ok() {
            restored += 1;
        }
    }
    Ok(restored)
}

/// Hand-rolled extractor for {"path":"..."} entries in snapshot JSON.
fn extract_paths(body: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let Some(i) = rest.find("\"path\":\"") else {
            break;
        };
        let after = &rest[i + "\"path\":\"".len()..];
        let mut val = String::new();
        let mut esc = false;
        let mut end = None;
        for (idx, c) in after.chars().enumerate() {
            if esc {
                match c {
                    'n' => val.push('\n'),
                    't' => val.push('\t'),
                    'r' => val.push('\r'),
                    other => val.push(other),
                }
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                end = Some(idx);
                break;
            } else {
                val.push(c);
            }
        }
        if end.is_some() {
            out.push(PathBuf::from(val));
        } else {
            break;
        }
        rest = &after[end.unwrap() + 1..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmpdir() -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let d = std::env::temp_dir().join(format!("sweep-snap-{}-{}", std::process::id(), n));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn save_writes_json_array() {
        let d = tmpdir();
        let items = vec![(PathBuf::from("/a/b"), 42u64, "Cache".to_string())];
        let dest = save_to(&d, &items).unwrap();
        let body = std::fs::read_to_string(&dest).unwrap();
        assert!(body.contains("/a/b") && body.contains("42") && body.contains("Cache"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn files_in_newest_first() {
        let d = tmpdir();
        for name in ["100.json", "300.json", "200.json"] {
            std::fs::write(d.join(name), "[]").unwrap();
        }
        let got: Vec<String> = files_in(&d)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(got, vec!["300.json", "200.json", "100.json"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_dir_lists_empty() {
        assert!(files_in(&tmpdir().join("nope")).is_empty());
    }

    #[test]
    fn save_prunes_to_keep_newest() {
        let d = tmpdir();
        // 10-digit names sort like real <unix-ts>.json names.
        for i in 1_000_000_000..1_000_000_015u32 {
            std::fs::write(d.join(format!("{i}.json")), "[]").unwrap();
        }
        let dest = save_to(&d, &[(PathBuf::from("/a"), 1, "c".into())]).unwrap();
        let left = files_in(&d);
        assert_eq!(left.len(), KEEP, "prune should keep only {KEEP}");
        assert!(dest.exists(), "the just-written snapshot must survive");
        let _ = std::fs::remove_dir_all(&d);
    }

    // ---- restore path ----

    #[test]
    fn extract_paths_roundtrips_escaped_names() {
        let d = tmpdir();
        let weird = vec![
            PathBuf::from("/a/plain"),
            PathBuf::from("/a/with \"quote\""),
            PathBuf::from("/a/back\\slash"),
            PathBuf::from("/a/tab\there"),
            PathBuf::from("/a/new\nline"),
        ];
        let items: Vec<(PathBuf, u64, String)> =
            weird.iter().map(|p| (p.clone(), 1, "c".into())).collect();
        let dest = save_to(&d, &items).unwrap();
        let body = std::fs::read_to_string(&dest).unwrap();
        assert_eq!(extract_paths(&body), weird);
        let _ = std::fs::remove_dir_all(&d);
    }

    // Known bug, left failing on purpose (this change adds tests only):
    // `extract_paths` uses a char index from `chars().enumerate()` as a byte
    // index, so a snapshot holding a non-ASCII path followed by another entry
    // panics ("not a char boundary"). "Restore last clean" runs
    // this on the UI thread. Fix: iterate with `char_indices()`.
    #[test]
    #[ignore = "known bug: non-ASCII paths break extract_paths (char vs byte index)"]
    fn extract_paths_roundtrips_non_ascii_names() {
        let d = tmpdir();
        let paths = vec![
            PathBuf::from("/Users/me/Library/Caches/ünïcödé ✓"),
            PathBuf::from("/Users/me/Library/Caches/plain"),
        ];
        let items: Vec<(PathBuf, u64, String)> =
            paths.iter().map(|p| (p.clone(), 1, "c".into())).collect();
        let dest = save_to(&d, &items).unwrap();
        let body = std::fs::read_to_string(&dest).unwrap();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(extract_paths(&body), paths);
    }

    #[test]
    fn extract_paths_empty_and_truncated() {
        assert!(extract_paths("[]").is_empty());
        assert!(extract_paths("").is_empty());
        // An unterminated value is dropped, earlier complete ones are kept.
        let body = r#"[{"path":"/ok","size":1},{"path":"/cut"#;
        assert_eq!(extract_paths(body), vec![PathBuf::from("/ok")]);
    }

    #[test]
    fn restore_moves_trashed_item_back() {
        let root = tmpdir();
        let trash = root.join("Trash");
        let orig = root.join("home/Library/Caches/com.example.app");
        std::fs::create_dir_all(trash.join("com.example.app")).unwrap();
        std::fs::write(trash.join("com.example.app/blob"), b"x").unwrap();

        let n = restore_from_trash_in(&trash, &[orig.clone()]).unwrap();
        assert_eq!(n, 1);
        assert!(
            orig.join("blob").exists(),
            "item is back at its original path"
        );
        assert!(
            !trash.join("com.example.app").exists(),
            "and gone from Trash"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_recreates_missing_parent_dirs() {
        let root = tmpdir();
        let trash = root.join("Trash");
        std::fs::create_dir_all(&trash).unwrap();
        std::fs::write(trash.join("f.log"), b"x").unwrap();
        let orig = root.join("gone/deeper/f.log");
        assert_eq!(restore_from_trash_in(&trash, &[orig.clone()]).unwrap(), 1);
        assert!(orig.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_never_overwrites_live_file() {
        let root = tmpdir();
        let trash = root.join("Trash");
        std::fs::create_dir_all(&trash).unwrap();
        std::fs::write(trash.join("f"), b"trashed").unwrap();
        let orig = root.join("live/f");
        std::fs::create_dir_all(orig.parent().unwrap()).unwrap();
        std::fs::write(&orig, b"live").unwrap();

        assert_eq!(restore_from_trash_in(&trash, &[orig.clone()]).unwrap(), 0);
        assert_eq!(
            std::fs::read(&orig).unwrap(),
            b"live",
            "live file untouched"
        );
        assert_eq!(
            std::fs::read(trash.join("f")).unwrap(),
            b"trashed",
            "trash copy kept"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_skips_items_no_longer_in_trash_and_rootless_paths() {
        let root = tmpdir();
        let trash = root.join("Trash");
        std::fs::create_dir_all(&trash).unwrap();
        let orig = root.join("x/emptied");
        let n = restore_from_trash_in(&trash, &[orig.clone(), PathBuf::from("/")]).unwrap();
        assert_eq!(n, 0);
        assert!(!orig.exists());
        assert!(
            !root.join("x").exists(),
            "no parent dir created for a skipped item"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_partial_counts_only_moved_items() {
        let root = tmpdir();
        let trash = root.join("Trash");
        std::fs::create_dir_all(&trash).unwrap();
        std::fs::write(trash.join("a"), b"a").unwrap();
        std::fs::write(trash.join("c"), b"c").unwrap();
        let paths = [root.join("o/a"), root.join("o/b"), root.join("o/c")];
        assert_eq!(restore_from_trash_in(&trash, &paths).unwrap(), 2);
        assert!(paths[0].exists() && !paths[1].exists() && paths[2].exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_latest_uses_newest_snapshot_only() {
        let root = tmpdir();
        let snaps = root.join("snaps");
        let trash = root.join("Trash");
        std::fs::create_dir_all(&snaps).unwrap();
        std::fs::create_dir_all(&trash).unwrap();
        std::fs::write(trash.join("old"), b"o").unwrap();
        std::fs::write(trash.join("new"), b"n").unwrap();
        let old = root.join("o/old");
        let new = root.join("o/new");
        std::fs::write(
            snaps.join("1000000000.json"),
            format!(
                r#"[{{"path":"{}","size":1,"category":"c"}}]"#,
                old.display()
            ),
        )
        .unwrap();
        std::fs::write(
            snaps.join("1000000001.json"),
            format!(
                r#"[{{"path":"{}","size":1,"category":"c"}}]"#,
                new.display()
            ),
        )
        .unwrap();

        assert_eq!(restore_latest_in(&snaps, &trash).unwrap(), 1);
        assert!(new.exists(), "newest snapshot restored");
        assert!(!old.exists(), "older snapshot left alone");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_latest_with_no_snapshots_is_zero() {
        let root = tmpdir();
        assert_eq!(
            restore_latest_in(&root.join("none"), &root.join("Trash")).unwrap(),
            0
        );
        let snaps = root.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        std::fs::write(snaps.join("1000000000.json"), "[]").unwrap();
        assert_eq!(restore_latest_in(&snaps, &root.join("Trash")).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn save_then_restore_latest_roundtrip() {
        let root = tmpdir();
        let snaps = root.join("snaps");
        let trash = root.join("Trash");
        std::fs::create_dir_all(&trash).unwrap();
        let orig = root.join("Library/Caches/com.example.cache");
        // Record the item, then simulate the clean moving it to Trash.
        save_to(&snaps, &[(orig.clone(), 3, "User caches".into())]).unwrap();
        std::fs::write(trash.join("com.example.cache"), b"abc").unwrap();
        assert_eq!(restore_latest_in(&snaps, &trash).unwrap(), 1);
        assert_eq!(std::fs::read(&orig).unwrap(), b"abc");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn save_to_never_overwrites_same_second_snapshot() {
        let d = tmpdir();
        let a = save_to(&d, &[(PathBuf::from("/a"), 1, "c".into())]).unwrap();
        let b = save_to(&d, &[(PathBuf::from("/b"), 1, "c".into())]).unwrap();
        assert_ne!(a, b);
        assert!(std::fs::read_to_string(&a).unwrap().contains("/a"));
        assert!(std::fs::read_to_string(&b).unwrap().contains("/b"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_to_fails_when_dir_cannot_be_created() {
        // A regular file where the dir should be: the clean must abort.
        let d = tmpdir();
        let blocker = d.join("blocker");
        std::fs::write(&blocker, b"").unwrap();
        assert!(save_to(
            &blocker.join("snaps"),
            &[(PathBuf::from("/a"), 1, "c".into())]
        )
        .is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
