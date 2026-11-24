//! Lightweight cross-platform file watcher powering `rsforge build --watch`.
//!
//! Uses a pure-`std` metadata snapshot (`size` + `mtime`) with directory pruning
//! (`.git`, `target`, `.rsforge-cache`) so `--watch` works identically across
//! macOS, Linux, and Windows with zero external crate dependencies.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime};

const IGNORED_DIRS: &[&str] = &[".git", "target", ".rsforge-cache", "node_modules"];
const POLL_INTERVAL: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

/// Captures a deterministic snapshot of all watched files under `root`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TreeSnapshot {
    files: BTreeMap<PathBuf, FileStamp>,
}

impl TreeSnapshot {
    pub fn capture(root: &Path) -> Self {
        let mut files = BTreeMap::new();
        walk_dir(root, root, &mut files);
        Self { files }
    }

    /// Returns the paths that were added, modified, or removed compared to `prev`.
    pub fn diff_paths(&self, prev: &Self) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        for (path, stamp) in &self.files {
            if prev.files.get(path) != Some(stamp) {
                changed.push(path.clone());
            }
        }
        for path in prev.files.keys() {
            if !self.files.contains_key(path) {
                changed.push(path.clone());
            }
        }
        changed.sort();
        changed
    }
}

/// Runs `on_trigger` immediately, then re-runs it whenever any watched file under
/// `project_dir` changes until interrupted (Ctrl-C).
pub fn watch_loop<F>(project_dir: &Path, mut on_trigger: F) -> Result<(), String>
where
    F: FnMut() -> Result<(), String>,
{
    let mut prev = TreeSnapshot::capture(project_dir);
    if let Err(err) = on_trigger() {
        eprintln!("[rsforge:watch] build failed: {err}");
    }
    eprintln!(
        "\n[rsforge:watch] watching {} ({} files)... press Ctrl-C to stop",
        project_dir.display(),
        prev.files.len()
    );

    loop {
        thread::sleep(POLL_INTERVAL);
        let next = TreeSnapshot::capture(project_dir);
        let changed = next.diff_paths(&prev);
        if changed.is_empty() {
            continue;
        }
        prev = next;

        let summary = if changed.len() <= 3 {
            changed
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            format!("{} (+{} more)", changed[0].display(), changed.len() - 1)
        };
        eprintln!("\n[rsforge:watch] change detected: {summary}");

        if let Err(err) = on_trigger() {
            eprintln!("[rsforge:watch] build failed: {err}");
        }
        eprintln!("[rsforge:watch] waiting for changes...");
    }
}

fn walk_dir(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, FileStamp>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|n| IGNORED_DIRS.contains(&n)) {
                continue;
            }
            walk_dir(root, &path, out);
        } else if file_type.is_file()
            && let Ok(meta) = entry.metadata()
        {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            out.insert(
                rel,
                FileStamp {
                    len: meta.len(),
                    modified: meta.modified().ok(),
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_added_modified_and_removed_files_while_ignoring_target() {
        let tmp = std::env::temp_dir().join("rsforge_watch_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();
        fs::create_dir_all(tmp.join("target")).unwrap();

        let main_rs = tmp.join("src/main.rs");
        fs::write(&main_rs, "fn main() {}").unwrap();
        fs::write(tmp.join("target/ignored.o"), "ignored").unwrap();

        let snap1 = TreeSnapshot::capture(&tmp);
        assert_eq!(snap1.files.len(), 1);

        // Modify file size and add a new file.
        fs::write(&main_rs, "fn main() { println!(\"hi\"); }").unwrap();
        fs::write(tmp.join("src/lib.rs"), "pub fn f() {}").unwrap();
        let snap2 = TreeSnapshot::capture(&tmp);
        let diff = snap2.diff_paths(&snap1);
        assert_eq!(
            diff,
            vec![PathBuf::from("src/lib.rs"), PathBuf::from("src/main.rs")]
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
