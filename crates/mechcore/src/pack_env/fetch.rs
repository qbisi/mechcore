//! GitHub commit/archive fetching with per-transaction deduplication and
//! SHA-256 verification.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use mechcore_modpack::GitHubSource;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::cli::Failure;

/// Maximum uncompressed/downloadable archive bytes accepted over HTTP(S).
pub(crate) const MAX_DOWNLOAD_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_API_RESPONSE_BYTES: u64 = 1024 * 1024;

/// Injectable URL byte fetcher used by production HTTPS and unit tests.
pub(crate) type Fetch<'a> = dyn FnMut(&str, u64) -> Result<Vec<u8>, Failure> + 'a;

/// Default production fetcher (`https://`, plus `file://` for local test fixtures).
pub(crate) fn fetch_url_bytes(url: &str, max_bytes: u64) -> Result<Vec<u8>, Failure> {
    if let Some(file_path) = url.strip_prefix("file://") {
        let path = Path::new(file_path);
        let file = fs::File::open(path)
            .map_err(|error| Failure::failed(format!("cannot open {url}: {error}")))?;
        let mut bytes = Vec::new();
        file.take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| Failure::failed(format!("cannot read {url}: {error}")))?;
        if bytes.len() as u64 > max_bytes {
            return Err(Failure::refused(format!(
                "{url} exceeds maximum download size ({max_bytes} bytes)"
            )));
        }
        return Ok(bytes);
    }

    if url.starts_with("https://") {
        #[allow(
            deprecated,
            reason = "ring avoids aws-lc-rs CMake/C++ build dependency for static musl and Nix builds"
        )]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(30)))
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let mut response = agent
            .get(url)
            .header("User-Agent", "mechcore")
            .call()
            .map_err(|error| Failure::failed(format!("cannot fetch {url}: {error}")))?;
        let mut reader = response
            .body_mut()
            .as_reader()
            .take(max_bytes.saturating_add(1));
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).map_err(|error| {
            Failure::failed(format!("cannot read response from {url}: {error}"))
        })?;
        if bytes.len() as u64 > max_bytes {
            return Err(Failure::refused(format!(
                "{url} exceeds maximum download size ({max_bytes} bytes)"
            )));
        }
        return Ok(bytes);
    }

    Err(Failure::usage(format!(
        "unsupported URL scheme {url:?}: only `https://` is permitted"
    )))
}

/// Validates that `s` is exactly `n` ASCII hexadecimal digits.
pub(crate) fn check_hex(s: &str, n: usize, label: &str) -> Result<(), Failure> {
    if s.len() != n || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Failure::refused(format!(
            "invalid {label} {s:?}: expected {n} hexadecimal digits"
        )));
    }
    Ok(())
}

/// Queries the current HEAD commit SHA for a [`GitHubSource`].
pub(crate) fn query_github_head(
    source: &GitHubSource,
    fetch: &mut Fetch<'_>,
) -> Result<String, Failure> {
    #[derive(Deserialize)]
    struct Commit {
        sha: String,
    }
    let mut url = format!(
        "https://api.github.com/repos/{}/commits?per_page=1",
        source.repo_slug()
    );
    if let Some(branch) = &source.branch {
        url.push_str("&sha=");
        url.push_str(branch);
    }
    let bytes = fetch(&url, MAX_API_RESPONSE_BYTES)?;
    let commits: Vec<Commit> = serde_json::from_slice(&bytes).map_err(|e| {
        Failure::failed(format!(
            "invalid GitHub response for {}: {e}",
            source.canonical()
        ))
    })?;
    let rev = commits
        .into_iter()
        .next()
        .ok_or_else(|| Failure::failed(format!("no commits found for {}", source.canonical())))?
        .sha;
    check_hex(&rev, 40, "GitHub commit rev")?;
    Ok(rev)
}

/// One downloaded GitHub archive materialized temporarily inside a transaction
/// or ephemeral run directory.
#[derive(Clone, Debug)]
pub(crate) struct DownloadedSource {
    pub(crate) rev: String,
    pub(crate) sha256: String,
    pub(crate) zip_path: PathBuf,
}

/// Per-transaction / per-run download cache ensuring each `(GitHubSource, rev)`
/// archive is fetched at most once and each channel HEAD is queried at most once.
pub(crate) struct SourceDownloadCache {
    downloads_dir: PathBuf,
    heads: BTreeMap<GitHubSource, String>,
    archives: BTreeMap<(GitHubSource, String), DownloadedSource>,
    next_id: usize,
}

impl SourceDownloadCache {
    pub(crate) fn new(downloads_dir: PathBuf) -> Self {
        Self {
            downloads_dir,
            heads: BTreeMap::new(),
            archives: BTreeMap::new(),
            next_id: 0,
        }
    }

    /// Resolves the commit rev for `source`, reusing a cached HEAD query if
    /// already queried in this transaction.
    pub(crate) fn resolve_head(
        &mut self,
        source: &GitHubSource,
        fetch: &mut Fetch<'_>,
    ) -> Result<String, Failure> {
        if let Some(rev) = self.heads.get(source) {
            return Ok(rev.clone());
        }
        let rev = query_github_head(source, fetch)?;
        self.heads.insert(source.clone(), rev.clone());
        Ok(rev)
    }

    /// Downloads (or reuses from this transaction's cache) the archive for
    /// `(source, rev)`. If `expected_sha256` is provided, rejects any mismatch.
    pub(crate) fn ensure_archive(
        &mut self,
        source: &GitHubSource,
        rev: &str,
        expected_sha256: Option<&str>,
        fetch: &mut Fetch<'_>,
    ) -> Result<DownloadedSource, Failure> {
        let key = (source.clone(), rev.to_owned());
        if let Some(cached) = self.archives.get(&key) {
            if let Some(expected) = expected_sha256
                && cached.sha256 != expected
            {
                return Err(Failure::refused(format!(
                    "SHA-256 mismatch for {}@{rev}: expected {expected}, got {}",
                    source.canonical(),
                    cached.sha256
                )));
            }
            return Ok(cached.clone());
        }

        let url = format!(
            "https://github.com/{}/archive/{rev}.zip",
            source.repo_slug()
        );
        let bytes = fetch(&url, MAX_DOWNLOAD_ARCHIVE_BYTES)?;
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        if let Some(expected) = expected_sha256
            && sha256 != expected
        {
            return Err(Failure::refused(format!(
                "SHA-256 mismatch downloading {url}: expected {expected}, got {sha256}"
            )));
        }

        fs::create_dir_all(&self.downloads_dir).map_err(|e| {
            Failure::failed(format!(
                "cannot create temporary download directory {}: {e}",
                self.downloads_dir.display()
            ))
        })?;
        let zip_path = self
            .downloads_dir
            .join(format!("source-{}.zip", self.next_id));
        self.next_id += 1;
        fs::write(&zip_path, &bytes).map_err(|e| {
            Failure::failed(format!(
                "cannot write temporary archive {}: {e}",
                zip_path.display()
            ))
        })?;

        let entry = DownloadedSource {
            rev: rev.to_owned(),
            sha256,
            zip_path,
        };
        self.archives.insert(key, entry.clone());
        Ok(entry)
    }
}
