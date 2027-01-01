//! Pure dependency-graph resolution, GitHub source/reference parsing, and
//! package-ID validation for `ModPack` v3.
//!
//! This module performs zero filesystem or network I/O; callers inject a
//! [`ManifestLoader`] (reading from installed directories, staging dirs,
//! ephemeral local paths, or in-memory test fixtures).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::pack::PackManifest;

/// Maximum number of distinct packages admitted in a single resolved graph.
pub const MAX_GRAPH_PACKAGES: usize = 256;

/// Maximum dependency chain depth admitted during graph traversal.
pub const MAX_GRAPH_DEPTH: usize = 64;

/// Returns `true` if `value` is a valid package ID (`[a-z0-9][a-z0-9_-]{0,63}`).
#[must_use]
pub fn is_valid_package_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

/// Validates a package ID.
///
/// # Errors
///
/// Returns an error if `id` violates [`is_valid_package_id`].
pub fn validate_package_id(id: &str) -> Result<(), String> {
    if is_valid_package_id(id) {
        return Ok(());
    }
    Err(format!(
        "invalid pack id {id:?}: must start with lowercase ASCII alphanumeric and contain only [a-z0-9_-] (1..=64 chars)"
    ))
}

fn is_valid_github_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Validates a safe forward-slash relative subdirectory selector (`#subdir`).
///
/// # Errors
///
/// Returns an error if `subdir` is empty, contains forbidden characters, has
/// leading/trailing/double slashes, or contains `.` or `..` segments.
pub fn validate_subdir(subdir: &str) -> Result<(), String> {
    if subdir.is_empty()
        || subdir.contains(['#', ':', '\\', '\0'])
        || subdir.starts_with('/')
        || subdir.ends_with('/')
        || subdir.split('/').any(|seg| matches!(seg, "" | "." | ".."))
    {
        return Err(format!("invalid pack subdirectory {subdir:?}"));
    }
    Ok(())
}

/// A GitHub repository channel (`github:owner/repo[/branch]`).
///
/// Omitting the branch tracks the repository's default branch and is a
/// distinct channel from explicitly naming a branch (e.g. `/master`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitHubSource {
    pub owner: String,
    pub repo: String,
    pub branch: Option<String>,
}

impl GitHubSource {
    /// Parses `github:owner/repo[/branch]` (rejecting any `#subdir` fragment).
    ///
    /// # Errors
    ///
    /// Returns an error if `raw` is not a valid GitHub channel specification.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let invalid =
            || format!("invalid GitHub source {raw:?}, expected github:owner/repo[/branch]");
        if raw.contains('#') {
            return Err(invalid());
        }
        let spec = raw.strip_prefix("github:").ok_or_else(invalid)?;
        let (owner, tail) = spec.split_once('/').ok_or_else(invalid)?;
        let (repo, branch) = tail
            .split_once('/')
            .map_or((tail, None), |(name, br)| (name, Some(br)));
        if !is_valid_github_segment(owner)
            || !is_valid_github_segment(repo)
            || branch.is_some_and(|b| !b.split('/').all(is_valid_github_segment))
        {
            return Err(invalid());
        }
        Ok(Self {
            owner: owner.to_owned(),
            repo: repo.to_owned(),
            branch: branch.map(str::to_owned),
        })
    }

    /// Returns `owner/repo`.
    #[must_use]
    pub fn repo_slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// Returns the canonical `github:owner/repo[/branch]` channel key.
    #[must_use]
    pub fn canonical(&self) -> String {
        match &self.branch {
            Some(branch) => format!("github:{}/{}/{branch}", self.owner, self.repo),
            None => format!("github:{}/{}", self.owner, self.repo),
        }
    }
}

impl fmt::Display for GitHubSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.canonical())
    }
}

impl Serialize for GitHubSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.canonical())
    }
}

impl<'de> Deserialize<'de> for GitHubSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// A remote GitHub package reference (`github:owner/repo[/branch][#subdir]`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitHubPackageRef {
    pub source: GitHubSource,
    pub subdir: Option<String>,
}

impl GitHubPackageRef {
    /// Parses `github:owner/repo[/branch][#subdir]`.
    ///
    /// # Errors
    ///
    /// Returns an error if the source or optional `#subdir` is invalid.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let invalid = || {
            format!(
                "invalid GitHub pack reference {raw:?}, expected github:owner/repo[/branch][#subdir]"
            )
        };
        let (source_raw, subdir_raw) = raw
            .split_once('#')
            .map_or((raw, None), |(src, sub)| (src, Some(sub)));
        let source = GitHubSource::parse(source_raw).map_err(|_| invalid())?;
        let subdir = match subdir_raw {
            Some(sub) => {
                validate_subdir(sub).map_err(|_| invalid())?;
                Some(sub.to_owned())
            }
            None => None,
        };
        Ok(Self { source, subdir })
    }

    /// Returns the canonical `github:owner/repo[/branch][#subdir]` string.
    #[must_use]
    pub fn canonical(&self) -> String {
        match &self.subdir {
            Some(subdir) => format!("{}#{subdir}", self.source.canonical()),
            None => self.source.canonical(),
        }
    }
}

impl fmt::Display for GitHubPackageRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.canonical())
    }
}

impl Serialize for GitHubPackageRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.canonical())
    }
}

impl<'de> Deserialize<'de> for GitHubPackageRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Source identity of a package node in a resolved dependency graph.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PackageRef {
    /// Remote GitHub reference (`github:owner/repo[/branch][#subdir]`).
    GitHub(GitHubPackageRef),
    /// Installed local snapshot inside `<pack_home>/packs/<id>/` (`local:<id>`).
    LocalSnapshot(String),
    /// Ephemeral local filesystem directory or `.zip` archive (optionally with
    /// `#subdir`), used by `--pack` and `--override-input`.
    LocalPath {
        path: PathBuf,
        subdir: Option<String>,
    },
}

impl PackageRef {
    /// Formats a persisted lock root entry (`github:...` or `local:<id>`).
    #[must_use]
    pub fn lock_entry(&self) -> Option<String> {
        match self {
            Self::GitHub(gh) => Some(gh.canonical()),
            Self::LocalSnapshot(id) => Some(format!("local:{id}")),
            Self::LocalPath { .. } => None,
        }
    }

    /// Parses a persisted lock root entry (`github:...` or `local:<id>`).
    ///
    /// # Errors
    ///
    /// Returns an error if the entry is neither a valid `github:` reference
    /// nor a valid `local:<id>` marker.
    pub fn parse_lock_entry(raw: &str) -> Result<Self, String> {
        if let Some(id) = raw.strip_prefix("local:") {
            validate_package_id(id)?;
            return Ok(Self::LocalSnapshot(id.to_owned()));
        }
        GitHubPackageRef::parse(raw).map(Self::GitHub)
    }

    /// Returns the underlying GitHub reference, if this package comes from GitHub.
    #[must_use]
    pub const fn as_github(&self) -> Option<&GitHubPackageRef> {
        match self {
            Self::GitHub(gh) => Some(gh),
            Self::LocalSnapshot(_) | Self::LocalPath { .. } => None,
        }
    }
}

impl fmt::Display for PackageRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub(gh) => formatter.write_str(&gh.canonical()),
            Self::LocalSnapshot(id) => write!(formatter, "local:{id}"),
            Self::LocalPath { path, subdir } => match subdir {
                Some(sub) => write!(formatter, "{}#{sub}", path.display()),
                None => write!(formatter, "{}", path.display()),
            },
        }
    }
}

/// Minimal package metadata needed to resolve a dependency graph and mode index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedManifestInfo {
    pub manifest: PackManifest,
    /// Mode slugs directly declared under `modes/<slug>/mode.star` by this package.
    pub declared_modes: Vec<String>,
}

/// Injectable manifest provider for pure dependency-graph resolution.
pub trait ManifestLoader {
    /// Loads and validates `pack.yaml` plus directly declared mode slugs for
    /// `reference`. `expected_id` is `Some(id)` when resolving a keyed root or
    /// dependency edge, and `None` for an unkeyed ephemeral root.
    ///
    /// # Errors
    ///
    /// Returns an error if the package cannot be fetched, read, or validated.
    fn load_manifest(
        &mut self,
        expected_id: Option<&str>,
        reference: &PackageRef,
    ) -> Result<LoadedManifestInfo, String>;
}

impl<F> ManifestLoader for F
where
    F: FnMut(Option<&str>, &PackageRef) -> Result<LoadedManifestInfo, String>,
{
    fn load_manifest(
        &mut self,
        expected_id: Option<&str>,
        reference: &PackageRef,
    ) -> Result<LoadedManifestInfo, String> {
        self(expected_id, reference)
    }
}

/// One resolved package in a [`PackageGraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageNode {
    pub id: String,
    pub manifest: PackManifest,
    pub reference: PackageRef,
    pub is_root: bool,
    pub declared_modes: Vec<String>,
    /// Direct dependency IDs in deterministic sorted order (post-override).
    pub dependencies: Vec<String>,
    /// Direct dependent IDs in deterministic sorted order.
    pub dependents: Vec<String>,
}

/// Validated, acyclic dependency graph and mode index across one or more roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageGraph {
    roots: BTreeSet<String>,
    nodes: BTreeMap<String, PackageNode>,
    /// Maps each mode slug to the unique package ID that directly declares it.
    modes: BTreeMap<String, String>,
    /// Shortest/first root-to-node chain recorded for diagnostics.
    chains: BTreeMap<String, Vec<String>>,
}

struct ResolveState<'a, L: ManifestLoader> {
    overrides: &'a BTreeMap<String, PackageRef>,
    loader: &'a mut L,
    roots: BTreeSet<String>,
    nodes: BTreeMap<String, PackageNode>,
    seen_sources: BTreeMap<String, (PackageRef, Vec<String>)>,
    used_overrides: BTreeSet<String>,
    visiting: Vec<String>,
    done: BTreeSet<String>,
}

impl<L: ManifestLoader> ResolveState<'_, L> {
    fn resolve_root(
        &mut self,
        expected_id: Option<&str>,
        root_ref: &PackageRef,
    ) -> Result<(), String> {
        if let Some(exp) = expected_id {
            validate_package_id(exp)?;
            if let Some((existing_ref, existing_chain)) = self.seen_sources.get(exp) {
                if existing_ref != root_ref {
                    return Err(format_source_conflict(
                        exp,
                        existing_ref,
                        existing_chain,
                        root_ref,
                        &[exp.to_owned()],
                    ));
                }
                self.roots.insert(exp.to_owned());
                if let Some(node) = self.nodes.get_mut(exp) {
                    node.is_root = true;
                }
                return Ok(());
            }
        }

        let info = self.loader.load_manifest(expected_id, root_ref)?;
        info.manifest.validate()?;
        let id = info.manifest.id.clone();
        if let Some(exp) = expected_id
            && id != exp
        {
            return Err(format!(
                "package manifest id {id:?} does not match expected root id {exp:?} (from {root_ref})"
            ));
        }

        if let Some((existing_ref, existing_chain)) = self.seen_sources.get(&id) {
            if existing_ref != root_ref {
                return Err(format_source_conflict(
                    &id,
                    existing_ref,
                    existing_chain,
                    root_ref,
                    std::slice::from_ref(&id),
                ));
            }
            self.roots.insert(id.clone());
            if let Some(node) = self.nodes.get_mut(&id) {
                node.is_root = true;
            }
            return Ok(());
        }

        self.ensure_capacity()?;
        self.roots.insert(id.clone());
        self.seen_sources
            .insert(id.clone(), (root_ref.clone(), vec![id.clone()]));
        self.visit_loaded(info, root_ref.clone(), true)
    }

    fn visit_loaded(
        &mut self,
        info: LoadedManifestInfo,
        reference: PackageRef,
        is_root: bool,
    ) -> Result<(), String> {
        let id = info.manifest.id.clone();
        if self.visiting.len() >= MAX_GRAPH_DEPTH {
            return Err(format!(
                "dependency graph depth exceeds limit ({MAX_GRAPH_DEPTH}) at {}",
                format_chain(&self.visiting)
            ));
        }
        self.visiting.push(id.clone());

        let mut dep_ids = Vec::with_capacity(info.manifest.dependencies.len());
        for (dep_id, raw_dep_ref) in &info.manifest.dependencies {
            validate_package_id(dep_id)?;
            // Validate declared GitHub reference syntax BEFORE applying overrides.
            let parsed_gh = GitHubPackageRef::parse(raw_dep_ref)
                .map_err(|err| format!("pack {id:?} dependency {dep_id:?}: {err}"))?;

            let edge_ref = if let Some(override_ref) = self.overrides.get(dep_id) {
                self.used_overrides.insert(dep_id.clone());
                override_ref.clone()
            } else {
                PackageRef::GitHub(parsed_gh)
            };

            if let Some(cycle_start) = self.visiting.iter().position(|v| v == dep_id) {
                let mut cycle: Vec<String> = self.visiting[cycle_start..].to_vec();
                cycle.push(dep_id.clone());
                return Err(format!(
                    "dependency cycle detected: {} (via {})",
                    format_chain(&cycle),
                    format_chain(&self.visiting)
                ));
            }

            let mut current_chain = self.visiting.clone();
            current_chain.push(dep_id.clone());

            if let Some((existing_ref, existing_chain)) = self.seen_sources.get(dep_id) {
                if existing_ref != &edge_ref {
                    return Err(format_source_conflict(
                        dep_id,
                        existing_ref,
                        existing_chain,
                        &edge_ref,
                        &current_chain,
                    ));
                }
                if self.done.contains(dep_id) {
                    dep_ids.push(dep_id.clone());
                    continue;
                }
            }

            self.ensure_capacity()?;
            let dep_info = self
                .loader
                .load_manifest(Some(dep_id), &edge_ref)
                .map_err(|err| {
                    format!(
                        "failed to load dependency {dep_id:?} ({edge_ref}) via {}: {err}",
                        format_chain(&current_chain)
                    )
                })?;
            dep_info.manifest.validate().map_err(|err| {
                format!(
                    "invalid manifest for dependency {dep_id:?} ({edge_ref}) via {}: {err}",
                    format_chain(&current_chain)
                )
            })?;
            if dep_info.manifest.id != *dep_id {
                return Err(format!(
                    "dependency id mismatch via {}: declared {dep_id:?}, but manifest at {edge_ref} declares {:?}",
                    format_chain(&current_chain),
                    dep_info.manifest.id
                ));
            }

            self.seen_sources
                .insert(dep_id.clone(), (edge_ref.clone(), current_chain));
            self.visit_loaded(dep_info, edge_ref, false)?;
            dep_ids.push(dep_id.clone());
        }

        self.visiting.pop();
        self.done.insert(id.clone());

        let mut declared_modes = info.declared_modes;
        declared_modes.sort();
        declared_modes.dedup();
        dep_ids.sort();
        dep_ids.dedup();

        let is_root = is_root || self.roots.contains(&id);
        self.nodes.insert(
            id.clone(),
            PackageNode {
                id,
                manifest: info.manifest,
                reference,
                is_root,
                declared_modes,
                dependencies: dep_ids,
                dependents: Vec::new(),
            },
        );
        Ok(())
    }

    fn ensure_capacity(&self) -> Result<(), String> {
        if self.seen_sources.len() >= MAX_GRAPH_PACKAGES {
            return Err(format!(
                "dependency graph exceeds maximum package limit ({MAX_GRAPH_PACKAGES})"
            ));
        }
        Ok(())
    }
}

impl PackageGraph {
    /// Resolves a complete dependency graph from `roots` and optional
    /// per-package-ID dependency `overrides`, using `loader` to fetch each
    /// distinct package manifest at most once.
    ///
    /// # Errors
    ///
    /// Returns an error on invalid package IDs or dependency syntax, ID
    /// mismatches, source conflicts, dependency cycles, duplicate mode slugs
    /// across packages, unused overrides, or graph size/depth limits.
    pub fn resolve(
        roots: &[(Option<String>, PackageRef)],
        overrides: &BTreeMap<String, PackageRef>,
        loader: &mut impl ManifestLoader,
    ) -> Result<Self, String> {
        for override_id in overrides.keys() {
            validate_package_id(override_id)?;
        }

        let mut state = ResolveState {
            overrides,
            loader,
            roots: BTreeSet::new(),
            nodes: BTreeMap::new(),
            seen_sources: BTreeMap::new(),
            used_overrides: BTreeSet::new(),
            visiting: Vec::new(),
            done: BTreeSet::new(),
        };

        for (expected_id, root_ref) in roots {
            state.resolve_root(expected_id.as_deref(), root_ref)?;
        }

        let unused: Vec<&str> = overrides
            .keys()
            .filter(|id| !state.used_overrides.contains(id.as_str()))
            .map(String::as_str)
            .collect();
        if !unused.is_empty() {
            return Err(format!(
                "override input did not match any reachable dependency: {}",
                unused.join(", ")
            ));
        }

        // Populate reverse edges (dependents) in deterministic order.
        let edges: Vec<(String, Vec<String>)> = state
            .nodes
            .iter()
            .map(|(id, node)| (id.clone(), node.dependencies.clone()))
            .collect();
        for (parent, deps) in edges {
            for dep in deps {
                if let Some(child) = state.nodes.get_mut(&dep) {
                    child.dependents.push(parent.clone());
                }
            }
        }
        for node in state.nodes.values_mut() {
            node.dependents.sort();
            node.dependents.dedup();
        }

        let chains: BTreeMap<String, Vec<String>> = state
            .seen_sources
            .into_iter()
            .map(|(id, (_, chain))| (id, chain))
            .collect();

        // Index declared modes and reject cross-package collisions.
        let mut modes: BTreeMap<String, String> = BTreeMap::new();
        for node in state.nodes.values() {
            for mode_slug in &node.declared_modes {
                if let Some(existing_owner) = modes.insert(mode_slug.clone(), node.id.clone()) {
                    let first_chain = chains
                        .get(&existing_owner)
                        .map_or_else(|| existing_owner.clone(), |c| format_chain(c));
                    let second_chain = chains
                        .get(&node.id)
                        .map_or_else(|| node.id.clone(), |c| format_chain(c));
                    return Err(format!(
                        "duplicate mode {mode_slug:?} declared by both {existing_owner:?} ({first_chain}) and {:?} ({second_chain})",
                        node.id
                    ));
                }
            }
        }

        Ok(Self {
            roots: state.roots,
            nodes: state.nodes,
            modes,
            chains,
        })
    }

    /// Explicit root package IDs in sorted order.
    #[must_use]
    pub const fn roots(&self) -> &BTreeSet<String> {
        &self.roots
    }

    /// All reachable packages keyed by package ID.
    #[must_use]
    pub const fn nodes(&self) -> &BTreeMap<String, PackageNode> {
        &self.nodes
    }

    /// Returns a specific resolved package node by ID.
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&PackageNode> {
        self.nodes.get(id)
    }

    /// Mode index mapping `mode_slug -> declaring_package_id`.
    #[must_use]
    pub const fn modes(&self) -> &BTreeMap<String, String> {
        &self.modes
    }

    /// Returns the package ID that directly declares `mode_slug`.
    #[must_use]
    pub fn mode_owner(&self, mode_slug: &str) -> Option<&str> {
        self.modes.get(mode_slug).map(String::as_str)
    }

    /// Returns the recorded root-to-node chain for `id`, if present.
    #[must_use]
    pub fn chain_to(&self, id: &str) -> Option<&[String]> {
        self.chains.get(id).map(Vec::as_slice)
    }

    /// Returns the deterministic dependency-first transitive closure of
    /// `entry_id` (each reachable package appears exactly once; `entry_id`
    /// appears last).
    ///
    /// # Errors
    ///
    /// Returns an error if `entry_id` is not present in the graph.
    pub fn closure_for(&self, entry_id: &str) -> Result<Vec<&PackageNode>, String> {
        if !self.nodes.contains_key(entry_id) {
            return Err(format!("package {entry_id:?} is not in the resolved graph"));
        }
        let mut visited = BTreeSet::new();
        let mut out = Vec::new();
        // Explicit iterative post-order DFS to guarantee bounded stack usage.
        let mut stack: Vec<(&str, bool)> = vec![(entry_id, false)];
        while let Some((current, expanded)) = stack.pop() {
            if expanded {
                out.push(&self.nodes[current]);
                continue;
            }
            if !visited.insert(current) {
                continue;
            }
            stack.push((current, true));
            // Push dependencies in reverse sorted order so they pop in sorted order.
            for dep in self.nodes[current].dependencies.iter().rev() {
                if !visited.contains(dep.as_str()) {
                    stack.push((dep.as_str(), false));
                }
            }
        }
        Ok(out)
    }

    /// Returns all simple dependency chains from explicit roots down to
    /// `target_id` (excluding the trivial `[target_id]` chain when `target_id`
    /// is itself a root). Useful for explaining why a package cannot be removed.
    #[must_use]
    pub fn dependency_chains_to(&self, target_id: &str) -> Vec<Vec<String>> {
        let mut results = Vec::new();
        if !self.nodes.contains_key(target_id) {
            return results;
        }
        let mut stack: Vec<Vec<String>> = self
            .roots
            .iter()
            .filter(|r| r.as_str() != target_id)
            .map(|r| vec![r.clone()])
            .collect();
        stack.reverse();
        while let Some(path) = stack.pop() {
            let Some(current) = path.last() else {
                continue;
            };
            let Some(node) = self.nodes.get(current) else {
                continue;
            };
            for dep in node.dependencies.iter().rev() {
                if dep == target_id {
                    let mut found = path.clone();
                    found.push(dep.clone());
                    results.push(found);
                } else if !path.contains(dep) && results.len() < 32 {
                    let mut next = path.clone();
                    next.push(dep.clone());
                    stack.push(next);
                }
            }
        }
        results.sort();
        results
    }

    /// Returns every distinct [`GitHubSource`] referenced by any reachable node.
    #[must_use]
    pub fn reachable_github_sources(&self) -> BTreeSet<GitHubSource> {
        self.nodes
            .values()
            .filter_map(|node| node.reference.as_github().map(|gh| gh.source.clone()))
            .collect()
    }
}

fn format_chain(chain: &[String]) -> String {
    chain.join(" -> ")
}

fn format_source_conflict(
    id: &str,
    first_ref: &PackageRef,
    first_chain: &[String],
    second_ref: &PackageRef,
    second_chain: &[String],
) -> String {
    format!(
        "source conflict for package {id:?}: {first_ref} (via {}) conflicts with {second_ref} (via {})",
        format_chain(first_chain),
        format_chain(second_chain)
    )
}

#[cfg(test)]
#[path = "graph_tests.rs"]
mod tests;
