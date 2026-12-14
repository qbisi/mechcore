//! Safe local replay library scanning and path resolution.

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use mechcore_engine::{Error, Result};
use serde::Serialize;

const REPLAY_EXTENSIONS: &[&str] = &["yaml", "yml", "mcfr", "grbr"];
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
    /// Returns [`mechcore_engine::ErrorKind::Usage`] if `path` is not a readable directory.
    pub fn open(path: impl AsRef<Path>, label: Option<String>) -> Result<Self> {
        let canonical = fs::canonicalize(path.as_ref()).map_err(|err| {
            Error::usage(format!(
                "library directory {} is not accessible: {err}",
                path.as_ref().display()
            ))
        })?;
        if !canonical.is_dir() {
            return Err(Error::usage(format!(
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
        let Some(ext) = path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
        else {
            continue;
        };
        if !REPLAY_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        let Ok(rel) = path.strip_prefix(&root.path) else {
            continue;
        };
        let relative_path = to_posix(rel);
        let id = format!("{}/{relative_path}", root.label);
        if let Some(needle) = filter
            && !id.to_ascii_lowercase().contains(needle)
        {
            continue;
        }
        let size_bytes = fs::metadata(&path).map_or(0, |m| m.len());
        let display_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&relative_path)
            .to_owned();
        out.push(LibraryEntry {
            id,
            root: root.label.clone(),
            relative_path,
            display_name,
            extension: ext,
            size_bytes,
        });
    }
}

/// Resolves a library entry ID (`<root_label>/<relative_path>`) to a canonical
/// filesystem path verified to remain inside its configured root directory.
///
/// # Errors
///
/// Returns [`mechcore_engine::ErrorKind::Usage`] on malformed IDs and
/// [`mechcore_engine::ErrorKind::Refused`] if the root is unknown or the path
/// escapes its root directory.
pub fn resolve_entry(roots: &[LibraryRoot], entry_id: &str) -> Result<PathBuf> {
    let (root_label, rel_str) = entry_id
        .split_once('/')
        .ok_or_else(|| Error::usage(format!("library entry {entry_id:?} must be <root>/<path>")))?;
    let root = roots
        .iter()
        .find(|r| r.label == root_label)
        .ok_or_else(|| Error::refused(format!("unknown library root {root_label:?}")))?;
    let rel_path = Path::new(rel_str);
    if rel_path.is_absolute()
        || rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(Error::refused(format!(
            "library path {entry_id:?} contains disallowed path components"
        )));
    }
    let candidate = root.path.join(rel_path);
    let canonical = fs::canonicalize(&candidate).map_err(|err| {
        Error::refused(format!("library file {entry_id:?} cannot be read: {err}"))
    })?;
    if !canonical.starts_with(&root.path) || !canonical.is_file() {
        return Err(Error::refused(format!(
            "library path {entry_id:?} escapes its configured root or is not a file"
        )));
    }
    Ok(canonical)
}

fn to_posix(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_and_rejects_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("sub");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("fight.yaml"), "kind: fight\n").unwrap();
        fs::write(nested.join("notes.txt"), "ignored").unwrap();

        let root = LibraryRoot::open(dir.path(), Some("demo".into())).unwrap();
        let entries = scan_roots(std::slice::from_ref(&root), None, 100);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "demo/sub/fight.yaml");
        assert_eq!(entries[0].extension, "yaml");

        // Filter must apply before enforcing limit.
        fs::write(nested.join("alpha.yaml"), "kind: fight\n").unwrap();
        fs::write(nested.join("zeta.yaml"), "kind: fight\n").unwrap();
        let filtered = scan_roots(std::slice::from_ref(&root), Some("ZETA"), 1);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "demo/sub/zeta.yaml");

        let resolved = resolve_entry(std::slice::from_ref(&root), "demo/sub/fight.yaml").unwrap();
        assert!(resolved.ends_with("sub/fight.yaml"));

        assert!(resolve_entry(std::slice::from_ref(&root), "demo/../etc/passwd").is_err());
        assert!(resolve_entry(std::slice::from_ref(&root), "other/sub/fight.yaml").is_err());
    }
}
