use std::collections::BTreeMap;
use std::path::PathBuf;

use super::*;
use crate::pack::{PACK_SCHEMA_VERSION, PackManifest};

fn manifest(id: &str, deps: &[(&str, &str)]) -> PackManifest {
    PackManifest {
        schema_version: PACK_SCHEMA_VERSION,
        id: id.to_owned(),
        compat_build: None,
        dependencies: deps
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    }
}

fn gh(raw: &str) -> PackageRef {
    PackageRef::GitHub(GitHubPackageRef::parse(raw).expect("valid github ref"))
}

fn local_path(p: &str) -> PackageRef {
    PackageRef::LocalPath {
        path: PathBuf::from(p),
        subdir: None,
    }
}

#[test]
fn parses_and_rejects_github_sources_and_refs() {
    let default_br = GitHubSource::parse("github:qbisi/mechcore").unwrap();
    let master_br = GitHubSource::parse("github:qbisi/mechcore/master").unwrap();
    assert_ne!(default_br, master_br);
    assert_eq!(default_br.canonical(), "github:qbisi/mechcore");
    assert_eq!(master_br.canonical(), "github:qbisi/mechcore/master");

    let slash_branch = GitHubPackageRef::parse("github:alice/mods/release/v2#packs/sub").unwrap();
    assert_eq!(slash_branch.source.branch.as_deref(), Some("release/v2"));
    assert_eq!(slash_branch.subdir.as_deref(), Some("packs/sub"));
    assert_eq!(
        slash_branch.canonical(),
        "github:alice/mods/release/v2#packs/sub"
    );

    for bad in [
        "",
        "base-pack",
        "./local",
        "/abs/path",
        "path:./local",
        "local:base-pack",
        "file:///tmp/a.zip",
        "https://github.com/a/b",
        "github:",
        "github:owner",
        "github:owner/",
        "github:owner/repo/",
        "github:owner/repo//branch",
        "github:owner/repo/..",
        "github:owner/repo#",
        "github:owner/repo#/abs",
        "github:owner/repo#a/..",
        "github:owner/repo#a/./b",
        "github:owner/repo#a\\b",
        "github:owner/repo#a#b",
    ] {
        assert!(
            GitHubPackageRef::parse(bad).is_err(),
            "should reject {bad:?}"
        );
    }
}

#[test]
fn resolves_diamond_dependency_once_with_deterministic_closure() {
    let ref_a = "github:org/core#packs/base";
    let ref_c = "github:alice/community-units";
    let ref_b = "github:bob/survival";

    let mut loads = BTreeMap::<String, usize>::new();
    let mut catalog = BTreeMap::new();
    catalog.insert(
        gh(ref_a),
        LoadedManifestInfo {
            manifest: manifest("base-pack", &[]),
            declared_modes: vec!["standard".to_owned()],
        },
    );
    catalog.insert(
        gh(ref_c),
        LoadedManifestInfo {
            manifest: manifest("community-units", &[("base-pack", ref_a)]),
            declared_modes: vec![],
        },
    );
    catalog.insert(
        gh(ref_b),
        LoadedManifestInfo {
            manifest: manifest(
                "survival",
                &[("base-pack", ref_a), ("community-units", ref_c)],
            ),
            declared_modes: vec!["survival".to_owned()],
        },
    );

    let graph = PackageGraph::resolve(
        &[
            (Some("base-pack".to_owned()), gh(ref_a)),
            (Some("survival".to_owned()), gh(ref_b)),
        ],
        &BTreeMap::new(),
        &mut |_id: Option<&str>, r: &PackageRef| {
            *loads.entry(r.to_string()).or_default() += 1;
            catalog
                .get(r)
                .cloned()
                .ok_or_else(|| format!("missing {r}"))
        },
    )
    .expect("diamond resolves");

    assert_eq!(loads[ref_a], 1, "shared node A must be loaded once");
    assert_eq!(loads[ref_b], 1);
    assert_eq!(loads[ref_c], 1);

    let standard_closure: Vec<&str> = graph
        .closure_for("base-pack")
        .unwrap()
        .into_iter()
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(standard_closure, vec!["base-pack"]);

    let survival_closure: Vec<&str> = graph
        .closure_for("survival")
        .unwrap()
        .into_iter()
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(
        survival_closure,
        vec!["base-pack", "community-units", "survival"]
    );
    assert_eq!(graph.mode_owner("standard"), Some("base-pack"));
    assert_eq!(graph.mode_owner("survival"), Some("survival"));
}

#[test]
fn rejects_source_conflicts_across_channel_subdir_and_local_vs_remote() {
    let cases = [
        (
            "default vs explicit master channel",
            "github:org/core#packs/base",
            "github:org/core/master#packs/base",
        ),
        (
            "same source different subdir",
            "github:org/core#packs/base",
            "github:org/core#packs/alt",
        ),
        (
            "different repository",
            "github:org/core#packs/base",
            "github:fork/core#packs/base",
        ),
    ];

    for (label, first, second) in cases {
        let mut catalog = BTreeMap::new();
        catalog.insert(
            gh("github:bob/b"),
            LoadedManifestInfo {
                manifest: manifest("b", &[("a", first), ("c", "github:bob/c")]),
                declared_modes: vec![],
            },
        );
        catalog.insert(
            gh("github:bob/c"),
            LoadedManifestInfo {
                manifest: manifest("c", &[("a", second)]),
                declared_modes: vec![],
            },
        );
        catalog.insert(
            gh(first),
            LoadedManifestInfo {
                manifest: manifest("a", &[]),
                declared_modes: vec![],
            },
        );
        let err = PackageGraph::resolve(
            &[(Some("b".to_owned()), gh("github:bob/b"))],
            &BTreeMap::new(),
            &mut |_id: Option<&str>, r: &PackageRef| {
                catalog
                    .get(r)
                    .cloned()
                    .ok_or_else(|| format!("missing {r}"))
            },
        )
        .unwrap_err();
        assert!(
            err.contains("source conflict")
                && err.contains(first)
                && err.contains(second)
                && err.contains("b -> a")
                && err.contains("b -> c -> a"),
            "{label}: {err}"
        );
    }

    // Local snapshot vs remote GitHub package with the same ID also conflicts.
    let mut catalog = BTreeMap::new();
    catalog.insert(
        PackageRef::LocalSnapshot("a".to_owned()),
        LoadedManifestInfo {
            manifest: manifest("a", &[]),
            declared_modes: vec![],
        },
    );
    catalog.insert(
        gh("github:bob/b"),
        LoadedManifestInfo {
            manifest: manifest("b", &[("a", "github:qbisi/mechcore#packs/a")]),
            declared_modes: vec![],
        },
    );
    let err = PackageGraph::resolve(
        &[
            (
                Some("a".to_owned()),
                PackageRef::LocalSnapshot("a".to_owned()),
            ),
            (Some("b".to_owned()), gh("github:bob/b")),
        ],
        &BTreeMap::new(),
        &mut |_id: Option<&str>, r: &PackageRef| {
            catalog
                .get(r)
                .cloned()
                .ok_or_else(|| format!("missing {r}"))
        },
    )
    .unwrap_err();
    assert!(
        err.contains("source conflict") && err.contains("local:a"),
        "{err}"
    );
}

#[test]
fn rejects_self_loop_multi_node_cycle_id_mismatch_and_mode_collision() {
    // 1. Self-loop A -> A
    let err = PackageGraph::resolve(
        &[(None, gh("github:x/a"))],
        &BTreeMap::new(),
        &mut |_id: Option<&str>, _: &PackageRef| {
            Ok(LoadedManifestInfo {
                manifest: manifest("a", &[("a", "github:x/a")]),
                declared_modes: vec![],
            })
        },
    )
    .unwrap_err();
    assert!(err.contains("cycle") && err.contains("a -> a"), "{err}");

    // 2. Multi-node cycle A -> B -> C -> A
    let err = PackageGraph::resolve(
        &[(None, gh("github:x/a"))],
        &BTreeMap::new(),
        &mut |_id: Option<&str>, r: &PackageRef| {
            let m = match r.to_string().as_str() {
                "github:x/a" => manifest("a", &[("b", "github:x/b")]),
                "github:x/b" => manifest("b", &[("c", "github:x/c")]),
                "github:x/c" => manifest("c", &[("a", "github:x/a")]),
                other => return Err(other.to_owned()),
            };
            Ok(LoadedManifestInfo {
                manifest: m,
                declared_modes: vec![],
            })
        },
    )
    .unwrap_err();
    assert!(
        err.contains("cycle") && err.contains("a -> b -> c -> a"),
        "{err}"
    );

    // 3. Manifest ID mismatch
    let err = PackageGraph::resolve(
        &[(None, gh("github:x/root"))],
        &BTreeMap::new(),
        &mut |_id: Option<&str>, r: &PackageRef| {
            let m = match r.to_string().as_str() {
                "github:x/root" => manifest("root", &[("expected-dep", "github:x/dep")]),
                "github:x/dep" => manifest("actual-dep", &[]),
                other => return Err(other.to_owned()),
            };
            Ok(LoadedManifestInfo {
                manifest: m,
                declared_modes: vec![],
            })
        },
    )
    .unwrap_err();
    assert!(
        err.contains("mismatch") && err.contains("expected-dep") && err.contains("actual-dep"),
        "{err}"
    );

    // 4. Duplicate mode slug across two packages
    let err = PackageGraph::resolve(
        &[(None, gh("github:x/a")), (None, gh("github:x/b"))],
        &BTreeMap::new(),
        &mut |_id: Option<&str>, r: &PackageRef| {
            let id = if r.to_string().ends_with("/a") {
                "a"
            } else {
                "b"
            };
            Ok(LoadedManifestInfo {
                manifest: manifest(id, &[]),
                declared_modes: vec!["standard".to_owned()],
            })
        },
    )
    .unwrap_err();
    assert!(
        err.contains("duplicate mode")
            && err.contains("standard")
            && err.contains("\"a\"")
            && err.contains("\"b\""),
        "{err}"
    );
}

#[test]
fn overrides_rewrite_diamond_before_conflict_or_fetch_and_reject_unused() {
    let mut fetched = Vec::new();
    let mut overrides = BTreeMap::new();
    overrides.insert("a".to_owned(), local_path("/local/a"));

    // B depends on a@main and C; C depends on a@dev (would conflict without override!).
    // Overriding `a` rewrites BOTH edges to `/local/a` before conflict check or remote fetch.
    let graph = PackageGraph::resolve(
        &[(None, local_path("/local/b"))],
        &overrides,
        &mut |_id: Option<&str>, r: &PackageRef| {
            fetched.push(r.to_string());
            let m = match r.to_string().as_str() {
                "/local/b" => manifest(
                    "b",
                    &[
                        ("a", "github:qbisi/mechcore#packs/a"),
                        ("c", "github:alice/c"),
                    ],
                ),
                "github:alice/c" => manifest("c", &[("a", "github:other/fork/dev#packs/a")]),
                "/local/a" => manifest("a", &[]),
                other => return Err(format!("unexpected fetch {other}")),
            };
            Ok(LoadedManifestInfo {
                manifest: m,
                declared_modes: vec![],
            })
        },
    )
    .expect("override resolves conflict without touching remote a");

    assert!(
        !fetched
            .iter()
            .any(|f| f.contains("mechcore") || f.contains("fork"))
    );
    assert_eq!(graph.node("a").unwrap().reference, local_path("/local/a"));

    // Unused override must fail closed.
    overrides.insert("unused".to_owned(), local_path("/local/unused"));
    let err = PackageGraph::resolve(
        &[(None, local_path("/local/b"))],
        &overrides,
        &mut |_id: Option<&str>, r: &PackageRef| {
            let m = match r.to_string().as_str() {
                "/local/b" => manifest("b", &[("a", "github:qbisi/mechcore#packs/a")]),
                "/local/a" => manifest("a", &[]),
                other => return Err(other.to_owned()),
            };
            Ok(LoadedManifestInfo {
                manifest: m,
                declared_modes: vec![],
            })
        },
    )
    .unwrap_err();
    assert!(err.contains("unused"), "{err}");
}
