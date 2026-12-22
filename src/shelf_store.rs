use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// Metadata for a single file or folder stored on the shelf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfEntry {
    pub path: PathBuf,
    pub display_name: String,
    pub size_bytes: Option<u64>,
    pub is_dir: bool,
    pub selected: bool,
    pub icon_loaded: bool,
    pub missing: bool,
}

/// Persisted shelf item store backed by a JSON array of file paths.
/// Removing or clearing items never deletes or modifies user files on disk.
#[derive(Debug, Clone)]
pub struct ShelfStore {
    storage_path: Option<PathBuf>,
    entries: Vec<ShelfEntry>,
}

impl ShelfStore {
    /// Loads `shelf.json` from `path`, pruning nonexistent or duplicate entries.
    /// When pruning occurs, the cleaned list is persisted back atomically.
    /// Unreadable or corrupted JSON files are never overwritten.
    pub fn load_and_prune(path: &Path) -> (Self, Option<String>) {
        let storage_path = Some(path.to_path_buf());
        let contents = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return (
                    Self {
                        storage_path,
                        entries: Vec::new(),
                    },
                    None,
                );
            }
            Err(err) => {
                return (
                    Self {
                        storage_path,
                        entries: Vec::new(),
                    },
                    Some(format!("Failed to read shelf {}: {err}", path.display())),
                );
            }
        };

        let saved_paths: Vec<PathBuf> = match serde_json::from_str(&contents) {
            Ok(paths) => paths,
            Err(err) => {
                return (
                    Self {
                        storage_path,
                        entries: Vec::new(),
                    },
                    Some(format!("Failed to parse shelf {}: {err}", path.display())),
                );
            }
        };

        let mut entries = Vec::with_capacity(saved_paths.len());
        let mut seen = HashSet::with_capacity(saved_paths.len());
        let mut pruned = false;

        for saved_path in saved_paths {
            let key = dedup_key(&saved_path);
            if !seen.insert(key) {
                pruned = true;
                continue;
            }
            match build_entry(&saved_path) {
                Some(entry) => entries.push(entry),
                None => pruned = true,
            }
        }

        let store = Self {
            storage_path,
            entries,
        };

        if pruned {
            if let Err(err) = store.save_atomic() {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to persist pruned shelf store"
                );
            }
        }

        (store, None)
    }

    /// Creates an empty in-memory store with no backing file on disk.
    pub fn empty_in_memory() -> Self {
        Self {
            storage_path: None,
            entries: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_entries_in_memory(entries: Vec<ShelfEntry>) -> Self {
        Self {
            storage_path: None,
            entries,
        }
    }

    pub fn entries(&self) -> &[ShelfEntry] {
        &self.entries
    }

    /// Adds existing paths not already present (case-insensitive canonical dedup).
    /// Returns the newly added paths so the caller can lazily load their icons.
    pub fn add_paths(&mut self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let mut seen: HashSet<String> = self.entries.iter().map(|e| dedup_key(&e.path)).collect();
        let mut added = Vec::new();

        for path in paths {
            let key = dedup_key(path);
            if !seen.insert(key) {
                continue;
            }
            if let Some(entry) = build_entry(path) {
                added.push(entry.path.clone());
                self.entries.push(entry);
            }
        }

        added
    }

    pub fn remove_at(&mut self, idx: usize) {
        if idx < self.entries.len() {
            self.entries.remove(idx);
        }
    }

    /// Removes all entries from the shelf without touching files on disk.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn toggle_select(&mut self, idx: usize) {
        if let Some(entry) = self.entries.get_mut(idx) {
            entry.selected = !entry.selected;
        }
    }

    /// Clears the selection flag on all entries.
    pub fn clear_selection(&mut self) {
        for entry in &mut self.entries {
            entry.selected = false;
        }
    }

    /// Marks the matching entry's icon as loaded. Returns `true` if updated.
    pub fn mark_icon_loaded(&mut self, path: &Path) -> bool {
        let target = dedup_key(path);
        for entry in &mut self.entries {
            if dedup_key(&entry.path) == target {
                if !entry.icon_loaded {
                    entry.icon_loaded = true;
                    return true;
                }
                return false;
            }
        }
        false
    }

    /// Returns paths whose icons have not been loaded yet and are not known missing.
    pub fn unloaded_paths(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|e| !e.icon_loaded && !e.missing)
            .map(|e| e.path.clone())
            .collect()
    }

    /// Returns validated existing paths for drag-out.
    /// If `dragged_idx` is selected, drags all selected entries; otherwise drags only `dragged_idx`.
    /// Entries that vanished on disk are marked `missing = true` and excluded.
    pub fn paths_for_drag(&mut self, dragged_idx: usize) -> Vec<PathBuf> {
        let Some(dragged) = self.entries.get(dragged_idx) else {
            return Vec::new();
        };

        let indices: Vec<usize> = if dragged.selected {
            self.entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| e.selected.then_some(i))
                .collect()
        } else {
            vec![dragged_idx]
        };

        let mut valid_paths = Vec::with_capacity(indices.len());
        for idx in indices {
            let entry = &mut self.entries[idx];
            if entry.path.exists() {
                entry.missing = false;
                valid_paths.push(entry.path.clone());
            } else {
                entry.missing = true;
            }
        }

        valid_paths
    }

    /// Atomically writes shelf paths as a JSON array via `<file>.tmp` + rename.
    /// Returns `Ok(())` without writing for in-memory stores.
    pub fn save_atomic(&self) -> io::Result<()> {
        let Some(target_path) = self.storage_path.as_deref() else {
            return Ok(());
        };

        let parent = target_path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(dir) = parent {
            fs::create_dir_all(dir)?;
        }

        let mut tmp_name = target_path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| std::ffi::OsString::from("shelf.json"));
        tmp_name.push(".tmp");
        let tmp_path = match parent {
            Some(dir) => dir.join(tmp_name),
            None => PathBuf::from(tmp_name),
        };

        let paths: Vec<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
        let bytes = serde_json::to_vec_pretty(&paths)
            .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;

        let write_result = (|| -> io::Result<()> {
            let mut file = File::create(&tmp_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        if let Err(err) = fs::rename(&tmp_path, target_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        Ok(())
    }
}

fn build_entry(path: &Path) -> Option<ShelfEntry> {
    let meta = fs::metadata(path).ok()?;
    let is_dir = meta.is_dir();
    let size_bytes = if is_dir { None } else { Some(meta.len()) };
    Some(ShelfEntry {
        path: path.to_path_buf(),
        display_name: display_name_for(path),
        size_bytes,
        is_dir,
        selected: false,
        icon_loaded: false,
        missing: false,
    })
}

fn display_name_for(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn dedup_key(path: &Path) -> String {
    let normalized = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    normalized.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn load_and_prune_removes_missing_files_and_keeps_existing() {
        let dir = tempdir().unwrap();
        let keep = dir.path().join("keep.txt");
        let gone = dir.path().join("gone.txt");
        std::fs::write(&keep, b"hello").unwrap();
        let shelf_path = dir.path().join("shelf.json");
        std::fs::write(
            &shelf_path,
            serde_json::to_string(&vec![&keep, &gone]).unwrap(),
        )
        .unwrap();

        let (store, warn) = ShelfStore::load_and_prune(&shelf_path);
        assert!(warn.is_none());
        assert_eq!(store.entries().len(), 1);
        assert_eq!(store.entries()[0].path, keep);
        assert!(keep.exists());

        let persisted: Vec<PathBuf> =
            serde_json::from_str(&std::fs::read_to_string(&shelf_path).unwrap()).unwrap();
        assert_eq!(persisted, vec![keep]);
        assert!(!dir.path().join("shelf.json.tmp").exists());
    }

    #[test]
    fn corrupted_shelf_json_falls_back_to_empty_without_panic() {
        let dir = tempdir().unwrap();
        let shelf_path = dir.path().join("shelf.json");
        let raw = "{broken json";
        std::fs::write(&shelf_path, raw).unwrap();
        let (store, warn) = ShelfStore::load_and_prune(&shelf_path);
        assert!(warn.is_some());
        assert!(store.entries().is_empty());
        assert_eq!(std::fs::read_to_string(&shelf_path).unwrap(), raw);
    }

    #[test]
    fn add_paths_deduplicates_case_insensitively_and_records_folders() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("Doc.txt");
        let sub = dir.path().join("MyFolder");
        std::fs::write(&file, b"1234").unwrap();
        std::fs::create_dir(&sub).unwrap();
        let upper = PathBuf::from(file.to_string_lossy().to_uppercase());

        let (mut store, _) = ShelfStore::load_and_prune(&dir.path().join("shelf.json"));
        let added = store.add_paths(&[file.clone(), upper, sub.clone()]);
        assert_eq!(added.len(), 2);
        assert_eq!(store.entries().len(), 2);
        assert!(store
            .entries()
            .iter()
            .any(|e| e.is_dir && e.size_bytes.is_none()));
        assert!(store
            .entries()
            .iter()
            .any(|e| !e.is_dir && e.size_bytes == Some(4)));
    }

    #[test]
    fn paths_for_drag_uses_multi_selection_and_excludes_vanished_files() {
        let dir = tempdir().unwrap();
        let f1 = dir.path().join("a.png");
        let f2 = dir.path().join("b.png");
        std::fs::write(&f1, b"a").unwrap();
        std::fs::write(&f2, b"b").unwrap();

        let (mut store, _) = ShelfStore::load_and_prune(&dir.path().join("shelf.json"));
        store.add_paths(&[f1.clone(), f2.clone()]);
        store.toggle_select(0);
        store.toggle_select(1);
        std::fs::remove_file(&f2).unwrap();

        let drag_paths = store.paths_for_drag(0);
        assert_eq!(drag_paths, vec![f1.clone()]);
        assert!(store.entries()[1].missing);
        store.clear();
        assert!(store.entries().is_empty());
        assert!(f1.exists()); // Clear NEVER deletes original disk files
    }

    #[test]
    fn save_atomic_writes_valid_json_array_and_cleans_tmp_file() {
        let dir = tempdir().unwrap();
        let f1 = dir.path().join("report.pdf");
        std::fs::write(&f1, b"pdf").unwrap();
        let shelf_path = dir.path().join("nested").join("shelf.json");

        let (mut store, warn) = ShelfStore::load_and_prune(&shelf_path);
        assert!(warn.is_none());
        store.add_paths(std::slice::from_ref(&f1));
        store.save_atomic().unwrap();

        assert!(shelf_path.exists());
        assert!(!dir.path().join("nested").join("shelf.json.tmp").exists());
        let saved: Vec<PathBuf> =
            serde_json::from_str(&std::fs::read_to_string(&shelf_path).unwrap()).unwrap();
        assert_eq!(saved, vec![f1]);
    }
}
