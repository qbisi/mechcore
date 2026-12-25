//! Safe local replay library scanning and path resolution (`.yaml` / `.yml`).

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use serde::Serialize;

use crate::error::{Result, WorkbenchError};

const REPLAY_EXTENSIONS: &[&str] = &["yaml", "yml"];
const IGNORED_DIRS: &[&str] = &[".git", "target", "node_modules", ".venv", "dist"];

/// A configured local root directory exposed to the workbench library browser.
#[derive(Clone, Debug)]
pub struct LibraryRoot {
    pub label: String,
    pub path: PathBuf,
}

impl LibraryRoot {
    /// Canonicalizes `path` and assigns an optional display `label`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorKind::Usage`] if `path` is not a readable directory.
    pub fn open(path: impl AsRef<Path>, label: Option<String>) -> Result<Self> {
        let canonical = fs::canonicalize(path.as_ref()).map_err(|err| {
            WorkbenchError::usage(format!(
                "library directory {} is not accessible: {err}",
                path.as_ref().display()
            ))
        })?;
        if !canonical.is_dir() {
            return Err(WorkbenchError::usage(format!(
                "library path {} is not a directory",
                canonical.display()
            )));
        }
        let label = label
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                canonical
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| "library".to_owned());
        Ok(Self {
            label,
            path: canonical,
        })
    }
}

/// Summary of one replayable file discovered in a configured library root.
#[derive(Clone, Debug, Serialize)]
pub struct LibraryEntry {
    /// Stable opaque identifier (`<root_label>/<relative_posix_path>`).
    pub id: String,
    pub root: String,
    pub relative_path: String,
    pub display_name: String,
    pub extension: String,
    pub size_bytes: u64,
}

/// Lists candidate replay files under `roots` matching an optional
/// case-insensitive substring `query`, capped at `limit` in deterministic
/// sorted order.
#[must_use]
pub fn scan_roots(roots: &[LibraryRoot], query: Option<&str>, limit: usize) -> Vec<LibraryEntry> {
    let filter = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let mut entries = Vec::new();
    for root in roots {
        scan_dir(root, &root.path, filter.as_deref(), &mut entries, limit);
        if entries.len() >= limit {
            break;
        }
    }
    entries.sort_by(|a, b| a.id.cmp(&b.id));
    entries
}

fn scan_dir(
    root: &LibraryRoot,
    dir: &Path,
    filter: Option<&str>,
    out: &mut Vec<LibraryEntry>,
    limit: usize,
) {
    if out.len() >= limit {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<(PathBuf, bool)> = read_dir
        .filter_map(|e| {
            let entry = e.ok()?;
            let is_dir = entry.file_type().ok()?.is_dir();
            Some((entry.path(), is_dir))
        })
        .collect();
    children.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, is_dir) in children {
        if out.len() >= limit {
            break;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') || IGNORED_DIRS.contains(&name) {
            continue;
        }
        if is_dir {
            scan_dir(root, &path, filter, out, limit);
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        if !REPLAY_EXTENSIONS.contains(&ext_lower.as_str()) {
            continue;
        }
        let Ok(rel) = path.strip_prefix(&root.path) else {
            continue;
        };
        let relative_path = to_posix_path(rel);
        let id = format!("{}/{relative_path}", root.label);
        let display_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(name)
            .to_owned();
        if let Some(needle) = filter
            && !id.to_ascii_lowercase().contains(needle)
            && !display_name.to_ascii_lowercase().contains(needle)
        {
            continue;
        }
        let size_bytes = fs::metadata(&path).map_or(0, |m| m.len());
        out.push(LibraryEntry {
            id,
            root: root.label.clone(),
            relative_path,
            display_name,
            extension: ext_lower,
            size_bytes,
        });
    }
}

/// Resolves an opaque library entry ID (`<root_label>/<relative_posix_path>`)
/// to a canonicalized file path strictly inside the matching [`LibraryRoot`].
///
/// # Errors
///
/// Refuses unknown roots, path traversal segments, symlinks escaping the root,
/// unsupported file extensions, or non-regular files.
pub fn resolve_entry(roots: &[LibraryRoot], entry_id: &str) -> Result<PathBuf> {
    let trimmed = entry_id.trim();
    let Some((label, rel)) = trimmed.split_once('/') else {
        return Err(WorkbenchError::refused(format!(
            "invalid library entry {entry_id:?}; expected <root>/<relative_path>"
        )));
    };
    let Some(root) = roots.iter().find(|r| r.label == label) else {
        return Err(WorkbenchError::refused(format!(
            "unknown library root {label:?}"
        )));
    };
    let rel_path = Path::new(rel);
    if rel.is_empty()
        || rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(WorkbenchError::refused(format!(
            "refusing unsafe library path {entry_id:?}"
        )));
    }
    let candidate = root.path.join(rel_path);
    let canonical = fs::canonicalize(&candidate).map_err(|err| {
        WorkbenchError::refused(format!("cannot open library file {entry_id:?}: {err}"))
    })?;
    if !canonical.starts_with(&root.path) {
        return Err(WorkbenchError::refused(format!(
            "library path {entry_id:?} escapes configured root"
        )));
    }
    if !canonical.is_file() {
        return Err(WorkbenchError::refused(format!(
            "library path {entry_id:?} is not a file"
        )));
    }
    let ext = canonical
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !REPLAY_EXTENSIONS.contains(&ext.as_str()) {
        return Err(WorkbenchError::refused(format!(
            "unsupported replay file extension {ext:?} (expected .yaml or .yml)"
        )));
    }
    Ok(canonical)
}

fn to_posix_path(path: &Path) -> String {
    path.components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_yaml_only_and_rejects_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("fight.yaml"), "kind: layout\n").unwrap();
        fs::write(nested.join("replay.grbr"), b"binary").unwrap();
        fs::write(nested.join("notes.txt"), "ignored").unwrap();

        let root = LibraryRoot::open(dir.path(), Some("demo".into())).unwrap();
        let entries = scan_roots(std::slice::from_ref(&root), None, 100);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "demo/nested/fight.yaml");

        let resolved =
            resolve_entry(std::slice::from_ref(&root), "demo/nested/fight.yaml").unwrap();
        assert!(resolved.ends_with("nested/fight.yaml"));
        assert!(resolve_entry(std::slice::from_ref(&root), "demo/nested/replay.grbr").is_err());
        assert!(resolve_entry(std::slice::from_ref(&root), "demo/../escape.yaml").is_err());
    }
}
