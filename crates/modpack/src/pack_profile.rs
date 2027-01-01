//! Local Pack Store lookup and declarative `ModPack` profile resolution.
//!
//! Profiles unify a base `ModPack` and zero or more ordered RFC 7396 overlays
//! under a single declarative specification (`--profile <target>` /
//! `MECHCORE_PROFILE` / `<pack_home>/active-profile`), shared by `mechcore`
//! and other hosts without pulling any network or CLI dependencies into
//! `mechcore-document`.

use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use serde::{Deserialize, Serialize};

use crate::pack::PackKind;

/// Current supported declarative profile JSON schema version.
pub const PROFILE_SCHEMA_VERSION: u32 = 1;

/// Classification of a profile/store resolution error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileErrorKind {
    /// Invalid flag, missing profile/pack reference, or invalid name.
    Usage,
    /// Invalid profile document or unsupported schema version.
    Refused,
    /// Filesystem I/O or serialization failure.
    Failed,
}

/// Structured error returned by profile and local Pack Store operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileError {
    pub kind: ProfileErrorKind,
    pub message: String,
}

impl ProfileError {
    #[must_use]
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            kind: ProfileErrorKind::Usage,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn refused(message: impl Into<String>) -> Self {
        Self {
            kind: ProfileErrorKind::Refused,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            kind: ProfileErrorKind::Failed,
            message: message.into(),
        }
    }
}

impl fmt::Display for ProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ProfileError {}

/// Declarative `ModPack` stack specification (`*.profile.json` or
/// `<pack_home>/profiles/<name>.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackProfile {
    pub schema_version: u32,
    pub base: String,
    #[serde(default)]
    pub overlays: Vec<String>,
}

/// Where a resolved profile specification came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileOrigin {
    /// Named profile stored in `<pack_home>/profiles/<name>.json`.
    StoreNamed { name: String, path: PathBuf },
    /// Standalone declarative profile JSON file on disk.
    File { path: PathBuf },
    /// Direct single-pack shorthand (directory, `.zip`, or installed pack ref).
    DirectPack { target: String },
}

/// Fully resolved base pack and ordered overlay filesystem paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedProfile {
    pub origin: ProfileOrigin,
    pub base: PathBuf,
    pub overlays: Vec<PathBuf>,
}

impl ResolvedProfile {
    /// Returns a self-contained absolute path suitable for propagating via
    /// `MECHCORE_PROFILE` to child processes (preserving both `base` and all
    /// `overlays`).
    ///
    /// Uses [`std::path::absolute`] rather than [`Path::canonicalize`] so
    /// symlinks to standalone profile files retain their original parent
    /// directory when the child resolves relative `base`/`overlays` entries.
    #[must_use]
    pub fn env_value(&self) -> PathBuf {
        let raw = match &self.origin {
            ProfileOrigin::StoreNamed { path, .. } | ProfileOrigin::File { path } => path,
            ProfileOrigin::DirectPack { .. } => &self.base,
        };
        std::path::absolute(raw).unwrap_or_else(|_| raw.clone())
    }
}

/// Summary of one named profile stored in `<pack_home>/profiles/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StoredProfile {
    pub name: String,
    pub path: PathBuf,
    pub active: bool,
    pub base: String,
    pub overlays: Vec<String>,
}

/// Summary of a removed named profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RemovedProfile {
    pub name: String,
    pub path: PathBuf,
    pub cleared_active: bool,
}

/// Resolves the local Pack Store root directory per `docs/spec/modpack/pack.md`.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Failed`] when neither `MECHCORE_PACK_HOME`,
/// `XDG_DATA_HOME`, `LOCALAPPDATA` (Windows), nor `HOME` is set.
pub fn store_root() -> Result<PathBuf, ProfileError> {
    if let Some(home) = std::env::var_os("MECHCORE_PACK_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("mechcore").join("packs"));
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(local).join("mechcore").join("packs"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("mechcore")
            .join("packs"));
    }
    Err(ProfileError::failed(
        "cannot determine local Pack Store directory: set MECHCORE_PACK_HOME or HOME",
    ))
}

/// Returns the Pack Store bucket directory for `kind` (`packs/` or `overlays/`).
#[must_use]
pub fn bucket_dir(store: &Path, kind: PackKind) -> PathBuf {
    match kind {
        PackKind::Pack => store.join("packs"),
        PackKind::Overlay => store.join("overlays"),
    }
}

/// Returns the profiles directory inside `store` (`<store>/profiles/`).
#[must_use]
pub fn profiles_dir(store: &Path) -> PathBuf {
    store.join("profiles")
}

/// Returns the active-profile marker file path inside `store` (`<store>/active-profile`).
#[must_use]
pub fn active_profile_path(store: &Path) -> PathBuf {
    store.join("active-profile")
}

/// Returns the file path for a named profile inside `store`.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] when `name` is not a valid profile name.
pub fn profile_file_path(store: &Path, name: &str) -> Result<PathBuf, ProfileError> {
    validate_profile_name(name)?;
    Ok(profiles_dir(store).join(format!("{name}.json")))
}

/// Returns `true` if `value` is a valid lowercase identifier (`[a-z0-9_-]+`).
#[must_use]
pub fn is_valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn validate_identifier(label: &str, value: &str) -> Result<(), ProfileError> {
    if is_valid_identifier(value) {
        return Ok(());
    }
    Err(ProfileError::usage(format!(
        "invalid {label} {value:?}: must be non-empty lowercase ASCII alphanumeric, '-' or '_'"
    )))
}

/// Validates a profile name (`[a-z0-9_-]+`).
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] if invalid.
pub fn validate_profile_name(name: &str) -> Result<(), ProfileError> {
    validate_identifier("profile name", name)
}

/// Validates a pack identifier (`[a-z0-9_-]+`).
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] if invalid.
pub fn validate_pack_id(id: &str) -> Result<(), ProfileError> {
    validate_identifier("pack id", id)
}

/// Validates a single pack version segment (no path traversal or whitespace).
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] if invalid.
pub fn validate_version_segment(ver: &str) -> Result<(), ProfileError> {
    if ver.is_empty()
        || ver.contains('/')
        || ver.contains('\\')
        || ver.contains('\0')
        || ver.contains("..")
        || ver == "."
        || ver.chars().any(char::is_whitespace)
    {
        return Err(ProfileError::usage(format!("invalid pack version {ver:?}")));
    }
    Ok(())
}

/// Parses `<id>` or `<id>@<version>`.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] when the id or version segment is invalid.
pub fn parse_pack_ref(raw: &str) -> Result<(&str, Option<&str>), ProfileError> {
    if let Some((id, version)) = raw.split_once('@') {
        validate_pack_id(id)?;
        validate_version_segment(version)?;
        Ok((id, Some(version)))
    } else {
        validate_pack_id(raw)?;
        Ok((raw, None))
    }
}

/// Compares dotted version strings numerically per segment (e.g. `1.10.0 > 1.2.0`),
/// falling back to lexicographic comparison for non-numeric segments.
#[must_use]
pub fn cmp_versions(left: &str, right: &str) -> Ordering {
    let mut a = left.split('.');
    let mut b = right.split('.');
    loop {
        match (a.next(), b.next()) {
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    _ => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return left.cmp(right),
        }
    }
}

/// Returns sorted installed version directories containing `pack.yaml` under `id_dir`.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Failed`] on directory I/O errors.
pub fn installed_versions_for_id(id_dir: &Path) -> Result<Vec<String>, ProfileError> {
    if !id_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut versions: Vec<String> = read_sorted_subdirs(id_dir)?
        .into_iter()
        .filter(|ver| id_dir.join(ver).join("pack.yaml").is_file())
        .collect();
    versions.sort_by(|left, right| cmp_versions(left, right));
    Ok(versions)
}

/// Returns whether `raw` should be treated as an explicit filesystem path
/// rather than a logical Pack Store reference.
#[must_use]
pub fn is_explicit_path(raw: &str) -> bool {
    let (path, _) = crate::split_zip_path(Path::new(raw));
    raw.contains('/')
        || raw.contains('\\')
        || raw.starts_with('.')
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("json"))
        || path.exists()
}

/// Resolves `<id>[@<version>]` inside an explicit Pack Store root.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] when not installed, or
/// [`ProfileErrorKind::Failed`] on I/O errors.
pub fn resolve_in_store(
    store: &Path,
    id: &str,
    version: Option<&str>,
    kind: PackKind,
) -> Result<PathBuf, ProfileError> {
    let bucket = bucket_dir(store, kind);
    let id_dir = bucket.join(id);
    if let Some(ver) = version {
        let candidate = id_dir.join(ver);
        if candidate.join("pack.yaml").is_file() {
            return Ok(candidate);
        }
        return Err(ProfileError::usage(format!(
            "{} {id}@{ver} is not installed in Pack Store ({}); pass a path or install it with `mechcore pack add`",
            kind.label(),
            store.display()
        )));
    }
    let versions = installed_versions_for_id(&id_dir)?;
    let Some(latest) = versions.last() else {
        return Err(ProfileError::usage(format!(
            "{} {id:?} is not installed in Pack Store ({}); pass a path or install it with `mechcore pack add`",
            kind.label(),
            store.display()
        )));
    };
    Ok(id_dir.join(latest))
}

/// Resolves a pack or overlay target (explicit filesystem path or logical
/// `<id>[@<version>]` in the default Pack Store).
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] when empty, malformed, or not installed.
pub fn resolve_pack_target(raw: &str, kind: PackKind) -> Result<PathBuf, ProfileError> {
    if raw.trim().is_empty() {
        return Err(ProfileError::usage("pack target must not be empty"));
    }
    if is_explicit_path(raw) {
        return Ok(PathBuf::from(raw));
    }
    let (id, version) = parse_pack_ref(raw)?;
    let store = store_root()?;
    resolve_in_store(&store, id, version, kind)
}

/// Returns whether a `PackProfile` `base` or `overlays[i]` entry is
/// syntactically an explicit filesystem path (rather than a logical Pack Store
/// `<id>[@<version>]` reference). Never probes CWD so logical profile entries
/// cannot be hijacked by unrelated files in the caller's working directory.
#[must_use]
fn is_explicit_pack_entry(raw: &str) -> bool {
    let (path, _) = crate::split_zip_path(Path::new(raw));
    raw.contains('/')
        || raw.contains('\\')
        || raw.starts_with('.')
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

/// Resolves a pack or overlay entry from inside a [`PackProfile`] using an
/// explicit `store` root and optional base directory (for relative paths inside
/// standalone profile files).
///
/// Syntactically explicit paths resolve on the filesystem (relative paths
/// against `relative_to` when provided); logical `<id>[@<version>]` entries
/// always resolve strictly against the Pack Store without probing CWD.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] or [`ProfileErrorKind::Failed`].
pub fn resolve_pack_entry_in(
    store: Option<&Path>,
    relative_to: Option<&Path>,
    raw: &str,
    kind: PackKind,
) -> Result<PathBuf, ProfileError> {
    if raw.trim().is_empty() {
        return Err(ProfileError::usage(format!(
            "{} target must not be empty",
            kind.label()
        )));
    }
    let path = Path::new(raw);
    // Remote references stay symbolic until the host resolves its lock file.
    if raw.starts_with("github:") {
        return Ok(path.to_path_buf());
    }
    if is_explicit_pack_entry(raw) {
        if path.is_relative()
            && let Some(base_dir) = relative_to
        {
            return Ok(base_dir.join(path));
        }
        return Ok(path.to_path_buf());
    }
    let (id, version) = parse_pack_ref(raw)?;
    let store_buf = match store {
        Some(s) => s.to_path_buf(),
        None => store_root()?,
    };
    resolve_in_store(&store_buf, id, version, kind)
}

/// Normalizes a pack/overlay entry before storing it into a named profile in
/// the global Pack Store: logical `<id>[@<version>]` references are kept
/// verbatim, while explicit filesystem paths are canonicalized (or made
/// absolute against CWD) so the profile remains usable from any working
/// directory.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] or [`ProfileErrorKind::Failed`].
pub fn normalize_stored_entry(raw: &str, kind: PackKind) -> Result<String, ProfileError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProfileError::usage(format!(
            "{} target must not be empty",
            kind.label()
        )));
    }
    if trimmed.starts_with("github:") {
        return Ok(trimmed.to_owned());
    }
    if is_explicit_path(trimmed) {
        let path = Path::new(trimmed);
        let abs = if let Ok(canon) = path.canonicalize() {
            canon
        } else if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|error| {
                    ProfileError::failed(format!("cannot read current directory: {error}"))
                })?
                .join(path)
        };
        return Ok(abs.display().to_string());
    }
    let _ = parse_pack_ref(trimmed)?;
    Ok(trimmed.to_owned())
}

/// Reads and validates a declarative profile JSON file from disk.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Failed`] on I/O error or
/// [`ProfileErrorKind::Refused`] when JSON/schema validation fails.
pub fn read_profile_file(path: &Path) -> Result<PackProfile, ProfileError> {
    let text = fs::read_to_string(path).map_err(|error| {
        ProfileError::failed(format!("cannot read {}: {error}", path.display()))
    })?;
    let profile: PackProfile = serde_json::from_str(&text).map_err(|error| {
        ProfileError::refused(format!("invalid profile {}: {error}", path.display()))
    })?;
    validate_profile(&profile, &path.display().to_string())?;
    Ok(profile)
}

fn validate_profile(profile: &PackProfile, label: &str) -> Result<(), ProfileError> {
    if profile.schema_version != PROFILE_SCHEMA_VERSION {
        return Err(ProfileError::refused(format!(
            "unsupported profile schema_version {} in {label}, expected {PROFILE_SCHEMA_VERSION}",
            profile.schema_version
        )));
    }
    if profile.base.trim().is_empty() {
        return Err(ProfileError::refused(format!(
            "profile {label} must declare a non-empty `base`"
        )));
    }
    for (index, overlay) in profile.overlays.iter().enumerate() {
        if overlay.trim().is_empty() {
            return Err(ProfileError::refused(format!(
                "profile {label} has empty overlays[{index}]"
            )));
        }
    }
    Ok(())
}

/// Reads the currently active profile name from `<store>/active-profile`, if set.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Failed`] on I/O errors or
/// [`ProfileErrorKind::Refused`] if the marker contains an invalid profile name.
pub fn read_active_profile(store: &Path) -> Result<Option<String>, ProfileError> {
    let path = active_profile_path(store);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path).map_err(|error| {
        ProfileError::failed(format!("cannot read {}: {error}", path.display()))
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    validate_profile_name(trimmed).map_err(|err| {
        ProfileError::refused(format!(
            "invalid active-profile marker {}: {}",
            path.display(),
            err.message
        ))
    })?;
    Ok(Some(trimmed.to_owned()))
}

/// Marks an existing named profile in `store` as the active default profile.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`] if the name is invalid or not found.
pub fn set_active_profile(store: &Path, name: &str) -> Result<StoredProfile, ProfileError> {
    let path = profile_file_path(store, name)?;
    if !path.is_file() {
        return Err(ProfileError::usage(format!(
            "profile {name:?} does not exist in Pack Store ({}); create it with `mechcore pack profile set`",
            store.display()
        )));
    }
    let profile = read_profile_file(&path)?;
    atomic_write(
        store,
        &active_profile_path(store),
        format!("{name}\n").as_bytes(),
    )?;
    Ok(StoredProfile {
        name: name.to_owned(),
        path,
        active: true,
        base: profile.base,
        overlays: profile.overlays,
    })
}

/// Clears `<store>/active-profile`, returning the previously active profile name.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Failed`] on I/O errors.
pub fn clear_active_profile(store: &Path) -> Result<Option<String>, ProfileError> {
    let previous = read_active_profile(store)?;
    let path = active_profile_path(store);
    if path.exists() {
        fs::remove_file(&path).map_err(|error| {
            ProfileError::failed(format!("cannot remove {}: {error}", path.display()))
        })?;
    }
    Ok(previous)
}

/// Saves a named profile into `<store>/profiles/<name>.json`.
///
/// Refuses to overwrite an existing profile unless `force` is `true`.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`], [`ProfileErrorKind::Refused`], or
/// [`ProfileErrorKind::Failed`].
pub fn save_profile(
    store: &Path,
    name: &str,
    profile: &PackProfile,
    force: bool,
) -> Result<StoredProfile, ProfileError> {
    validate_profile_name(name)?;
    validate_profile(profile, name)?;
    let path = profile_file_path(store, name)?;
    if path.exists() && !force {
        return Err(ProfileError::refused(format!(
            "profile {name:?} already exists at {}; pass --force to replace it",
            path.display()
        )));
    }
    let dir = profiles_dir(store);
    let json = serde_json::to_string_pretty(profile)
        .map_err(|error| ProfileError::failed(format!("cannot serialize profile: {error}")))?;
    atomic_write(&dir, &path, format!("{json}\n").as_bytes())?;
    let active = read_active_profile(store)?.as_deref() == Some(name);
    Ok(StoredProfile {
        name: name.to_owned(),
        path,
        active,
        base: profile.base.clone(),
        overlays: profile.overlays.clone(),
    })
}

/// Lists all named profiles in `<store>/profiles/`, sorted by name.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Failed`] or [`ProfileErrorKind::Refused`].
pub fn list_profiles(store: &Path) -> Result<Vec<StoredProfile>, ProfileError> {
    let dir = profiles_dir(store);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let active = read_active_profile(store)?;
    let entries = fs::read_dir(&dir)
        .map_err(|error| ProfileError::failed(format!("cannot read {}: {error}", dir.display())))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            ProfileError::failed(format!("cannot read entry in {}: {error}", dir.display()))
        })?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && !stem.starts_with('.')
        {
            names.push((stem.to_owned(), path));
        }
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::with_capacity(names.len());
    for (name, path) in names {
        let profile = read_profile_file(&path)?;
        out.push(StoredProfile {
            active: active.as_deref() == Some(name.as_str()),
            name,
            path,
            base: profile.base,
            overlays: profile.overlays,
        });
    }
    Ok(out)
}

/// Removes a named profile from `<store>/profiles/`, clearing `active-profile`
/// if it referenced the removed profile.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`], [`ProfileErrorKind::Refused`], or
/// [`ProfileErrorKind::Failed`].
pub fn remove_profile(store: &Path, name: &str) -> Result<RemovedProfile, ProfileError> {
    let path = profile_file_path(store, name)?;
    if !path.is_file() {
        return Err(ProfileError::refused(format!(
            "profile {name:?} does not exist in {}",
            store.display()
        )));
    }
    fs::remove_file(&path).map_err(|error| {
        ProfileError::failed(format!("cannot remove {}: {error}", path.display()))
    })?;
    let cleared_active = if read_active_profile(store)?.as_deref() == Some(name) {
        let _ = clear_active_profile(store)?;
        true
    } else {
        false
    };
    Ok(RemovedProfile {
        name: name.to_owned(),
        path,
        cleared_active,
    })
}

/// Resolves a `--profile <target>` value into concrete base and overlay paths.
///
/// Accepts:
/// 1. A declarative profile JSON file path (e.g. `./dev.profile.json`),
/// 2. A direct pack path (directory or `.zip` archive),
/// 3. A named profile in `<pack_home>/profiles/<name>.json`, or
/// 4. An installed base pack `<id>[@<version>]` in `<pack_home>/packs/`.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`], [`ProfileErrorKind::Refused`], or
/// [`ProfileErrorKind::Failed`].
pub fn resolve_profile_target(raw: &str) -> Result<ResolvedProfile, ProfileError> {
    resolve_profile_target_in(None, raw)
}

/// Resolves a profile target using an optional explicit Pack Store root.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`], [`ProfileErrorKind::Refused`], or
/// [`ProfileErrorKind::Failed`].
pub fn resolve_profile_target_in(
    store: Option<&Path>,
    raw: &str,
) -> Result<ResolvedProfile, ProfileError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProfileError::usage("--profile target must not be empty"));
    }

    let as_path = Path::new(trimmed);
    let looks_like_json = crate::split_zip_path(as_path)
        .0
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    if looks_like_json && !trimmed.starts_with("github:") {
        let profile = read_profile_file(as_path)?;
        return resolve_pack_profile(
            store,
            as_path.parent(),
            &profile,
            ProfileOrigin::File {
                path: as_path.to_path_buf(),
            },
        );
    }

    if trimmed.starts_with("github:") || is_explicit_path(trimmed) {
        return Ok(ResolvedProfile {
            origin: ProfileOrigin::DirectPack {
                target: trimmed.to_owned(),
            },
            base: as_path.to_path_buf(),
            overlays: Vec::new(),
        });
    }

    let store_buf = match store {
        Some(s) => s.to_path_buf(),
        None => store_root()?,
    };

    if !trimmed.contains('@') && validate_profile_name(trimmed).is_ok() {
        let named_path = profiles_dir(&store_buf).join(format!("{trimmed}.json"));
        if named_path.is_file() {
            let profile = read_profile_file(&named_path)?;
            return resolve_pack_profile(
                Some(&store_buf),
                None,
                &profile,
                ProfileOrigin::StoreNamed {
                    name: trimmed.to_owned(),
                    path: named_path,
                },
            );
        }
    }

    let (id, version) = parse_pack_ref(trimmed)?;
    match resolve_in_store(&store_buf, id, version, PackKind::Pack) {
        Ok(base) => Ok(ResolvedProfile {
            origin: ProfileOrigin::DirectPack {
                target: trimmed.to_owned(),
            },
            base,
            overlays: Vec::new(),
        }),
        Err(err) if err.kind == ProfileErrorKind::Usage => Err(ProfileError::usage(format!(
            "profile or pack {trimmed:?} was not found in Pack Store ({}); pass a path, install a pack with `mechcore pack add`, or define a profile with `mechcore pack profile set`",
            store_buf.display()
        ))),
        Err(err) => Err(err),
    }
}

/// Resolves an already-parsed [`PackProfile`] against `store` and optional
/// `relative_to` directory.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`], [`ProfileErrorKind::Refused`], or
/// [`ProfileErrorKind::Failed`].
pub fn resolve_pack_profile(
    store: Option<&Path>,
    relative_to: Option<&Path>,
    profile: &PackProfile,
    origin: ProfileOrigin,
) -> Result<ResolvedProfile, ProfileError> {
    let base = resolve_pack_entry_in(store, relative_to, &profile.base, PackKind::Pack)?;
    let overlays = profile
        .overlays
        .iter()
        .map(|entry| resolve_pack_entry_in(store, relative_to, entry, PackKind::Overlay))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ResolvedProfile {
        origin,
        base,
        overlays,
    })
}

/// Resolves a named profile directly from `<store>/profiles/<name>.json`
/// without interpreting `name` as a working-directory path.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Usage`], [`ProfileErrorKind::Refused`], or
/// [`ProfileErrorKind::Failed`].
pub fn resolve_stored_profile(store: &Path, name: &str) -> Result<ResolvedProfile, ProfileError> {
    let path = profile_file_path(store, name)?;
    if !path.is_file() {
        return Err(ProfileError::usage(format!(
            "profile {name:?} does not exist in Pack Store ({}); run `mechcore pack profile use --clear` or pass --profile",
            store.display()
        )));
    }
    let profile = read_profile_file(&path)?;
    resolve_pack_profile(
        Some(store),
        None,
        &profile,
        ProfileOrigin::StoreNamed {
            name: name.to_owned(),
            path,
        },
    )
}

/// Resolves the effective profile according to precedence:
///
/// 1. Explicit CLI `--profile <target>`
/// 2. Environment variable `MECHCORE_PROFILE`
/// 3. Active profile marker `<pack_home>/active-profile`
///
/// Returns `Ok(None)` when none of the three are configured.
///
/// # Errors
///
/// Propagates profile/pack resolution errors when a target is configured or
/// when `<pack_home>/active-profile` points to a missing/corrupt profile.
pub fn resolve_effective_profile(
    cli_profile: Option<&str>,
) -> Result<Option<ResolvedProfile>, ProfileError> {
    if let Some(raw) = cli_profile {
        return resolve_profile_target(raw).map(Some);
    }
    if let Ok(env_raw) = std::env::var("MECHCORE_PROFILE")
        && !env_raw.trim().is_empty()
    {
        return resolve_profile_target(&env_raw).map(Some);
    }
    let Ok(store) = store_root() else {
        return Ok(None);
    };
    let Some(active_name) = read_active_profile(&store)? else {
        return Ok(None);
    };
    resolve_stored_profile(&store, &active_name).map(Some)
}

/// Returns sorted non-hidden immediate subdirectory names under `dir`.
///
/// # Errors
///
/// Returns [`ProfileErrorKind::Failed`] on directory I/O errors.
pub fn read_sorted_subdirs(dir: &Path) -> Result<Vec<String>, ProfileError> {
    let entries = fs::read_dir(dir)
        .map_err(|error| ProfileError::failed(format!("cannot read {}: {error}", dir.display())))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            ProfileError::failed(format!("cannot read entry in {}: {error}", dir.display()))
        })?;
        if entry.path().is_dir()
            && let Some(name) = entry.file_name().to_str()
            && !name.starts_with('.')
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn atomic_write(dir: &Path, target: &Path, bytes: &[u8]) -> Result<(), ProfileError> {
    fs::create_dir_all(dir).map_err(|error| {
        ProfileError::failed(format!("cannot create {}: {error}", dir.display()))
    })?;
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    let tmp = dir.join(format!(".mechcore-tmp-{pid}-{seq}"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|error| {
            ProfileError::failed(format!("cannot create {}: {error}", tmp.display()))
        })?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp);
        return Err(ProfileError::failed(format!(
            "cannot write {}: {error}",
            target.display()
        )));
    }
    drop(file);
    fs::rename(&tmp, target).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        ProfileError::failed(format!("cannot save {}: {error}", target.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_stub_pack(dir: &Path, id: &str, version: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("pack.yaml"),
            format!(
                "schema_version: {}\nid: {id}\nversion: \"{version}\"\nkind: pack\n",
                crate::pack::PACK_SCHEMA_VERSION
            ),
        )
        .unwrap();
    }

    #[test]
    fn version_ordering_handles_numeric_and_multi_segment_versions() {
        assert_eq!(cmp_versions("1.2.0", "1.10.0"), Ordering::Less);
        assert_eq!(cmp_versions("1.2.0.10", "1.2.0.2"), Ordering::Greater);
        assert_eq!(cmp_versions("1.0.0", "1.0.0"), Ordering::Equal);
    }

    #[test]
    fn parse_pack_ref_validates_id_and_version() {
        assert_eq!(parse_pack_ref("reference").unwrap(), ("reference", None));
        assert_eq!(
            parse_pack_ref("reference@1.0.0").unwrap(),
            ("reference", Some("1.0.0"))
        );
        assert!(parse_pack_ref("../evil").is_err());
        assert!(parse_pack_ref("RefUpper").is_err());
        assert!(parse_pack_ref("reference@../1.0").is_err());
    }

    #[test]
    fn store_named_profile_save_list_use_resolve_remove() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path();
        write_stub_pack(&store.join("packs/ref/1.0.0"), "ref", "1.0.0");
        write_stub_pack(&store.join("overlays/hd/1.0.0"), "hd", "1.0.0");

        let spec = PackProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            base: "ref@1.0.0".to_owned(),
            overlays: vec!["hd".to_owned()],
        };
        let saved = save_profile(store, "dev", &spec, false).unwrap();
        assert_eq!(saved.name, "dev");
        assert!(!saved.active);
        assert!(save_profile(store, "dev", &spec, false).is_err());
        assert!(save_profile(store, "dev", &spec, true).is_ok());

        let active = set_active_profile(store, "dev").unwrap();
        assert!(active.active);
        assert_eq!(read_active_profile(store).unwrap().as_deref(), Some("dev"));

        let listed = list_profiles(store).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].active);

        let resolved = resolve_profile_target_in(Some(store), "dev").unwrap();
        assert_eq!(resolved.base, store.join("packs/ref/1.0.0"));
        assert_eq!(resolved.overlays, vec![store.join("overlays/hd/1.0.0")]);
        assert!(matches!(
            resolved.origin,
            ProfileOrigin::StoreNamed { ref name, .. } if name == "dev"
        ));

        let removed = remove_profile(store, "dev").unwrap();
        assert!(removed.cleared_active);
        assert_eq!(read_active_profile(store).unwrap(), None);
        assert_eq!(list_profiles(store).unwrap(), Vec::<StoredProfile>::new());
    }

    #[test]
    fn standalone_profile_file_resolves_relative_paths_against_file_dir() {
        let temp = tempfile::tempdir().unwrap();
        let profile_dir = temp.path().join("configs");
        fs::create_dir_all(&profile_dir).unwrap();
        let profile_path = profile_dir.join("local.profile.json");
        fs::write(
            &profile_path,
            r#"{"schema_version":1,"base":"../base-pack","overlays":["../ov-1"]}"#,
        )
        .unwrap();

        let resolved =
            resolve_profile_target_in(Some(temp.path()), &profile_path.display().to_string())
                .unwrap();
        assert_eq!(resolved.base, profile_dir.join("../base-pack"));
        assert_eq!(resolved.overlays, vec![profile_dir.join("../ov-1")]);
        assert!(matches!(resolved.origin, ProfileOrigin::File { .. }));
    }

    #[test]
    fn logical_profile_entries_ignore_same_named_local_directories() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().join("store");
        write_stub_pack(&store.join("packs/ref/1.0.0"), "ref", "1.0.0");

        let decoy_dir = temp.path().join("configs");
        fs::create_dir_all(decoy_dir.join("ref@1.0.0")).unwrap();
        let profile_path = decoy_dir.join("logical.profile.json");
        fs::write(
            &profile_path,
            r#"{"schema_version":1,"base":"ref@1.0.0","overlays":[]}"#,
        )
        .unwrap();

        let resolved =
            resolve_profile_target_in(Some(&store), &profile_path.display().to_string()).unwrap();
        assert_eq!(resolved.base, store.join("packs/ref/1.0.0"));
    }

    #[cfg(unix)]
    #[test]
    fn env_value_preserves_symlink_parent_for_relative_profile_files() {
        let temp = tempfile::tempdir().unwrap();
        let real_dir = temp.path().join("real");
        let link_dir = temp.path().join("link");
        fs::create_dir_all(&real_dir).unwrap();
        fs::create_dir_all(&link_dir).unwrap();

        let real_profile = real_dir.join("dev.profile.json");
        fs::write(
            &real_profile,
            r#"{"schema_version":1,"base":"./local-pack","overlays":[]}"#,
        )
        .unwrap();
        let symlink_profile = link_dir.join("dev.profile.json");
        std::os::unix::fs::symlink(&real_profile, &symlink_profile).unwrap();

        let resolved =
            resolve_profile_target_in(Some(temp.path()), &symlink_profile.display().to_string())
                .unwrap();
        assert_eq!(resolved.base, link_dir.join("./local-pack"));
        assert_eq!(
            resolved.env_value(),
            std::path::absolute(&symlink_profile).unwrap()
        );
        assert_eq!(resolved.env_value().parent(), Some(link_dir.as_path()));
    }
}
