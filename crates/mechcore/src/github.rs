//! CLI-only GitHub pack sources. One branch pin covers every selector in that repository.
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use mechcore_engine::{MechEngine, inspect_pack};
use mechcore_modpack::{ResolvedProfile, pack_profile::store_root};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cli::Failure;
use crate::pack_store::{MAX_DOWNLOAD_ARCHIVE_BYTES, fetch_url_bytes};

pub(crate) const DEFAULT_PROFILE: &str = include_str!("../default-profile");
type Fetch<'a> = dyn FnMut(&str, u64) -> Result<Vec<u8>, Failure> + 'a;

struct Source<'a> {
    key: &'a str,
    repo: &'a str,
    branch: Option<&'a str>,
    dir: Option<&'a str>,
}

impl<'a> Source<'a> {
    fn parse(raw: &'a str) -> Result<Self, Failure> {
        let invalid = || {
            Failure::usage(format!(
                "invalid GitHub pack {raw:?}, expected github:owner/repo[/branch][#subdir]"
            ))
        };
        let (key, dir) = raw
            .split_once('#')
            .map_or((raw, None), |(k, d)| (k, Some(d)));
        let spec = key.strip_prefix("github:").ok_or_else(invalid)?;
        let (owner, tail) = spec.split_once('/').ok_or_else(invalid)?;
        let (name, branch) = tail
            .split_once('/')
            .map_or((tail, None), |(n, b)| (n, Some(b)));
        let valid = |s: &str| {
            !matches!(s, "" | "." | "..")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        if !valid(owner)
            || !valid(name)
            || branch.is_some_and(|b| !b.split('/').all(valid))
            || dir.is_some_and(|d| {
                d.contains(['#', ':', '\\', '\0'])
                    || d.split('/').any(|c| matches!(c, "" | "." | ".."))
            })
        {
            return Err(invalid());
        }
        Ok(Self {
            key,
            repo: &spec[..owner.len() + 1 + name.len()],
            branch,
            dir,
        })
    }
    fn head(&self, fetch: &mut Fetch<'_>) -> Result<String, Failure> {
        #[derive(Deserialize)]
        struct Commit {
            sha: String,
        }
        let mut url = format!(
            "https://api.github.com/repos/{}/commits?per_page=1",
            self.repo
        );
        if let Some(branch) = self.branch {
            url.push_str("&sha=");
            url.push_str(branch);
        }
        let commits: Vec<Commit> =
            serde_json::from_slice(&fetch(&url, 1024 * 1024)?).map_err(|e| {
                Failure::failed(format!("invalid GitHub response for {}: {e}", self.key))
            })?;
        let rev = commits
            .into_iter()
            .next()
            .ok_or_else(|| Failure::failed(format!("no commits for {}", self.key)))?
            .sha;
        check_hex(&rev, 40)?;
        Ok(rev)
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pin {
    pub rev: String,
    pub sha256: String,
}
pub(crate) type Pins = BTreeMap<String, Pin>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lock {
    version: u32,
    inputs: Pins,
}

fn check_hex(s: &str, n: usize) -> Result<(), Failure> {
    if s.len() != n || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Failure::refused(format!(
            "expected {n} hexadecimal digits in GitHub revision or digest"
        )));
    }
    Ok(())
}

fn io_error(e: impl std::fmt::Display) -> Failure {
    Failure::failed(format!("GitHub pack cache: {e}"))
}

fn read_lock(path: &Path) -> Result<Lock, Failure> {
    let data = match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Lock {
                version: 1,
                inputs: Pins::new(),
            });
        }
        other => other.map_err(io_error)?,
    };
    let lock: Lock = serde_json::from_slice(&data)
        .map_err(|e| Failure::refused(format!("invalid {}: {e}", path.display())))?;
    if lock.version != 1 {
        return Err(Failure::refused("unsupported packs.lock version"));
    }
    for pin in lock.inputs.values() {
        check_hex(&pin.rev, 40)?;
        check_hex(&pin.sha256, 64)?;
    }
    Ok(lock)
}

fn publish(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let dir = path.parent().expect("store file has a parent");
    fs::create_dir_all(dir).map_err(io_error)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io_error)?;
    tmp.write_all(bytes).map_err(io_error)?;
    tmp.persist(path).map_err(|e| io_error(e.error))?;
    Ok(())
}

fn cache_path(store: &Path, sha: &str) -> PathBuf {
    store.join("cache/github").join(format!("{sha}.zip"))
}

fn snapshot(
    store: &Path,
    source: &Source<'_>,
    previous: Option<&Pin>,
    update: bool,
    fetch: &mut Fetch<'_>,
) -> Result<Pin, Failure> {
    let rev = match previous {
        Some(pin) if !update => pin.rev.clone(),
        _ => source.head(fetch)?,
    };
    let expected = previous.filter(|p| p.rev == rev);
    if let Some(pin) = expected {
        let cache = cache_path(store, &pin.sha256);
        if cache.try_exists().map_err(io_error)? {
            let mut sha = Sha256::new();
            io::copy(&mut fs::File::open(&cache).map_err(io_error)?, &mut sha).map_err(io_error)?;
            if format!("{:x}", sha.finalize()) != pin.sha256 {
                return Err(Failure::refused(format!(
                    "SHA-256 mismatch in {}, remove the corrupted ZIP and retry",
                    cache.display()
                )));
            }
            return Ok(pin.clone());
        }
    }
    let url = format!("https://github.com/{}/archive/{rev}.zip", source.repo);
    let bytes = fetch(&url, MAX_DOWNLOAD_ARCHIVE_BYTES)?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    if expected.is_some_and(|pin| pin.sha256 != sha256) {
        return Err(Failure::refused(format!(
            "SHA-256 mismatch downloading {url}"
        )));
    }
    publish(&cache_path(store, &sha256), &bytes)?;
    Ok(Pin { rev, sha256 })
}

fn is_github(path: &Path) -> bool {
    path.to_str().is_some_and(|s| s.starts_with("github:"))
}

// Validate the entire selected stack before advancing any of its branch pins.
fn resolve(
    store: &Path,
    paths: &mut [PathBuf],
    update: bool,
    fetch: &mut Fetch<'_>,
    validate: impl FnOnce(&[PathBuf]) -> Result<(), Failure>,
) -> Result<Pins, Failure> {
    fs::create_dir_all(store).map_err(io_error)?;
    let file = store.join("packs.lock");
    let mut lock = read_lock(&file)?;
    let write = update
        || paths.iter().filter_map(|p| p.to_str()).any(|raw| {
            raw.starts_with("github:")
                && !lock
                    .inputs
                    .contains_key(raw.split('#').next().unwrap_or_default())
        });
    let _guard = if write {
        let guard = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(store.join(".packs.lock.guard"))
            .map_err(io_error)?;
        guard.lock().map_err(io_error)?;
        lock = read_lock(&file)?;
        Some(guard)
    } else {
        None
    };
    let mut selected = Pins::new();
    for path in paths.iter_mut().filter(|p| is_github(p)) {
        let source = Source::parse(path.to_str().expect("GitHub reference is UTF-8"))?;
        if !selected.contains_key(source.key) {
            let pin = snapshot(store, &source, lock.inputs.get(source.key), update, fetch)?;
            selected.insert(source.key.to_owned(), pin);
        }
        let mut local = cache_path(store, &selected[source.key].sha256);
        if let Some(dir) = source.dir {
            local.as_mut_os_string().push("#");
            local.as_mut_os_string().push(dir);
        }
        *path = local;
    }
    if selected.is_empty() {
        return Err(Failure::usage("profile has no github: inputs to update"));
    }
    let changed = selected.iter().any(|(k, v)| lock.inputs.get(k) != Some(v));
    if changed || update {
        validate(paths)?;
    }
    if changed {
        lock.inputs.extend(selected.clone());
        let bytes = serde_json::to_vec_pretty(&lock).map_err(|e| Failure::failed(e.to_string()))?;
        publish(&file, &bytes)?;
    }
    Ok(selected)
}

pub(crate) fn profile(profile: &mut ResolvedProfile, update: bool) -> Result<Pins, Failure> {
    if !update && !is_github(&profile.base) && !profile.overlays.iter().any(|p| is_github(p)) {
        return Ok(Pins::new());
    }
    let mut paths = vec![profile.base.clone()];
    paths.extend_from_slice(&profile.overlays);
    let pins = resolve(
        &store_root()?,
        &mut paths,
        update,
        &mut fetch_url_bytes,
        |paths| {
            let engine = MechEngine::load_pack_with_overlays(&paths[0], &paths[1..])?;
            engine.load_assets()?;
            Ok(())
        },
    )?;
    profile.base = paths.remove(0);
    profile.overlays = paths;
    Ok(pins)
}

pub(crate) fn single(
    store: &Path,
    raw: &str,
    update: bool,
    expected: Option<&str>,
) -> Result<(PathBuf, Pins), Failure> {
    let mut paths = [PathBuf::from(raw)];
    let pins = resolve(store, &mut paths, update, &mut fetch_url_bytes, |paths| {
        let (zip, _) = mechcore_modpack::split_zip_path(&paths[0]);
        if expected.is_some_and(|sha| !zip.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(sha)))
        {
            return Err(Failure::refused("SHA-256 mismatch for GitHub ZIP"));
        }
        inspect_pack(&paths[0]).map_err(Failure::refused)?;
        Ok(())
    })?;
    let [path] = paths;
    Ok((path, pins))
}

#[cfg(test)]
#[path = "github_tests.rs"]
mod tests;
