use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use mechcore_modpack::testing::{write_sandbox_dir, write_test_zip};

use super::tx::{FaultInjector, FaultPoint, LOCK_FILE, PACKS_DIR, TX_DIR, recover_if_needed};
use super::*;

fn rev_hex(tag: u8) -> String {
    format!("{tag:02x}").repeat(20)
}

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (rel, content) in files {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, content).unwrap();
    }
}

/// Builds a valid sandbox base pack (`id`, `mode_slug`, `compat_build`) into `dir`.
fn write_base_pack(dir: &Path, id: &str, mode_slug: &str) {
    write_sandbox_dir(dir).unwrap();
    fs::write(
        dir.join("pack.yaml"),
        format!("schema_version: 3\nid: {id}\ncompat_build: \"1.0.0\"\n"),
    )
    .unwrap();
    if mode_slug != "standard" {
        fs::rename(
            dir.join("modes/standard"),
            dir.join("modes").join(mode_slug),
        )
        .unwrap();
    }
}

/// Builds an extension unit pack adding `unit_slug` (cloned from sandbox sniper).
fn write_unit_ext_pack(
    dir: &Path,
    id: &str,
    unit_slug: &str,
    deps: &[(&str, &str)],
    sandbox_src: &Path,
) {
    let mut manifest = format!("schema_version: 3\nid: {id}\n");
    if !deps.is_empty() {
        manifest.push_str("dependencies:\n");
        for (k, v) in deps {
            let _ = writeln!(manifest, "  {k}: \"{v}\"");
        }
    }
    let sniper_yaml =
        fs::read_to_string(sandbox_src.join("rules/entities/units/sniper.yaml")).unwrap();
    write_files(
        dir,
        &[
            ("pack.yaml", &manifest),
            (
                &format!("rules/entities/units/{unit_slug}.yaml"),
                &sniper_yaml,
            ),
        ],
    );
}

/// Builds a mode extension pack declaring `modes/<mode_slug>/` (cloned from sandbox).
fn write_mode_ext_pack(
    dir: &Path,
    id: &str,
    mode_slug: &str,
    decline_supply: i32,
    deps: &[(&str, &str)],
    sandbox_src: &Path,
) {
    let mut manifest = format!("schema_version: 3\nid: {id}\n");
    if !deps.is_empty() {
        manifest.push_str("dependencies:\n");
        for (k, v) in deps {
            let _ = writeln!(manifest, "  {k}: \"{v}\"");
        }
    }
    fs::create_dir_all(dir.join("modes").join(mode_slug)).unwrap();
    fs::write(dir.join("pack.yaml"), manifest).unwrap();
    for entry in fs::read_dir(sandbox_src.join("modes/standard")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let mut text = fs::read_to_string(entry.path()).unwrap();
        if name == "economy.star" {
            text = text.replace(
                "register('decline', 50)",
                &format!("register('decline', {decline_supply})"),
            );
        }
        fs::write(dir.join("modes").join(mode_slug).join(name), text).unwrap();
    }
}

/// In-memory mock GitHub server tracking HEAD and archive download counts.
#[derive(Default)]
struct MockGitHub {
    /// `(repo_slug, Option<branch>) -> rev`
    heads: BTreeMap<(String, Option<String>), String>,
    /// `(repo_slug, rev) -> zip bytes`
    archives: BTreeMap<(String, String), Vec<u8>>,
    head_calls: BTreeMap<(String, Option<String>), usize>,
    archive_calls: BTreeMap<(String, String), usize>,
}

impl MockGitHub {
    fn register_zip(
        &mut self,
        repo_slug: &str,
        branch: Option<&str>,
        rev: String,
        zip_path: &Path,
    ) {
        let bytes = fs::read(zip_path).unwrap();
        self.heads.insert(
            (repo_slug.to_owned(), branch.map(str::to_owned)),
            rev.clone(),
        );
        self.archives.insert((repo_slug.to_owned(), rev), bytes);
    }

    fn fetch(&mut self, url: &str, _max_bytes: u64) -> Result<Vec<u8>, Failure> {
        if let Some(rest) = url.strip_prefix("https://api.github.com/repos/") {
            let (repo_slug, query) = rest
                .split_once("/commits?per_page=1")
                .ok_or_else(|| Failure::failed(format!("unexpected API URL {url}")))?;
            let branch = query.strip_prefix("&sha=").map(str::to_owned);
            let key = (repo_slug.to_owned(), branch);
            *self.head_calls.entry(key.clone()).or_default() += 1;
            let rev = self
                .heads
                .get(&key)
                .ok_or_else(|| Failure::failed(format!("mock 404 HEAD for {url}")))?;
            return Ok(format!(r#"[{{"sha":"{rev}"}}]"#).into_bytes());
        }
        if let Some(rest) = url.strip_prefix("https://github.com/") {
            let (repo_slug, tail) = rest
                .split_once("/archive/")
                .ok_or_else(|| Failure::failed(format!("unexpected archive URL {url}")))?;
            let rev = tail
                .strip_suffix(".zip")
                .ok_or_else(|| Failure::failed(format!("unexpected archive URL {url}")))?;
            let key = (repo_slug.to_owned(), rev.to_owned());
            *self.archive_calls.entry(key.clone()).or_default() += 1;
            let bytes = self
                .archives
                .get(&key)
                .ok_or_else(|| Failure::failed(format!("mock 404 archive for {url}")))?;
            return Ok(bytes.clone());
        }
        Err(Failure::failed(format!("unexpected mock URL {url}")))
    }
}

/// Captures recursive `(rel_path, bytes)` snapshot of `<pack_home>` excluding
/// `.environment.guard` to assert byte-exact immutability on failure/ephemeral runs.
fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        if !cur.exists() {
            return;
        }
        for entry in fs::read_dir(cur).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name == ".environment.guard" {
                continue;
            }
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn setup_diamond_mock(tmp: &Path) -> MockGitHub {
    let dir_a = tmp.join("src_a");
    write_base_pack(&dir_a, "mechabellum", "standard");
    let ref_a = DEFAULT_ROOT_REF.trim();
    let ref_c = "github:alice/community-units";
    let dir_c = tmp.join("src_c");
    write_unit_ext_pack(
        &dir_c,
        "community-units",
        "hover_tank",
        &[("mechabellum", ref_a)],
        &dir_a,
    );
    let dir_b = tmp.join("src_b");
    write_mode_ext_pack(
        &dir_b,
        "survival",
        "survival",
        90,
        &[("mechabellum", ref_a), ("community-units", ref_c)],
        &dir_a,
    );
    let zip_a = tmp.join("repo_a.zip");
    let zip_c = tmp.join("repo_c.zip");
    let zip_b = tmp.join("repo_b.zip");
    write_test_zip(&zip_a, &[("mechcore-master/packs/mechabellum", &dir_a)]);
    write_test_zip(&zip_c, &[("community-units-main", &dir_c)]);
    write_test_zip(&zip_b, &[("survival-main", &dir_b)]);

    let mut gh = MockGitHub::default();
    gh.register_zip("qbisi/mechcore", None, rev_hex(0x11), &zip_a);
    gh.register_zip("alice/community-units", None, rev_hex(0x22), &zip_c);
    gh.register_zip("bob/survival", None, rev_hex(0x33), &zip_b);
    gh
}

fn no_net(u: &str, _: u64) -> Result<Vec<u8>, Failure> {
    Err(Failure::failed(format!("unexpected net {u}")))
}

fn add_with_gh(home: &Path, target: &str, gh: &mut MockGitHub) -> Result<AddReport, Failure> {
    add_pack_with(
        home,
        target,
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::none(),
    )
}

#[test]
fn mode_isolation_keeps_standard_identical_when_survival_and_units_are_installed() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("pack_home");
    let mut gh = setup_diamond_mock(tmp.path());

    // Fresh environment: `pack list` is strictly offline and does not create packs.lock.
    let initial_list = list_packs(&home, true).unwrap();
    assert_eq!(initial_list.packs.len(), 0);
    assert!(!home.join(LOCK_FILE).exists());

    // First runtime command auto-initializes default root {mechabellum}.
    let rt_a = resolve_runtime_in(&home, &PackSelection::default(), true, &mut |u, m| {
        gh.fetch(u, m)
    })
    .unwrap()
    .unwrap();
    let base_fp = rt_a.engine.pack_info().fingerprint.clone();
    let base_unit_count = rt_a.engine.rules().units.len();
    drop(rt_a);

    // Add survival -> pulls community-units, reuses mechabellum without re-downloading.
    let add_b = add_with_gh(&home, "github:bob/survival", &mut gh).unwrap();
    assert_eq!((add_b.id.as_str(), add_b.action), ("survival", "added"));
    assert_eq!(
        gh.archive_calls[&("qbisi/mechcore".to_owned(), rev_hex(0x11))],
        1
    );
    assert!(!home.join(TX_DIR).exists());

    // Default & `--mode standard` match base fingerprint and unit pool.
    let rt_default = resolve_runtime_in(&home, &PackSelection::default(), true, &mut no_net)
        .unwrap()
        .unwrap();
    assert_eq!(rt_default.engine.pack_info().fingerprint, base_fp);
    assert_eq!(rt_default.engine.rules().units.len(), base_unit_count);
    assert!(!rt_default.engine.rules().units.contains_key("hover_tank"));
    assert_eq!(
        rt_default.engine.script_catalog().unwrap().slug(),
        "standard"
    );
    drop(rt_default);

    let rt_survival = resolve_runtime_in(
        &home,
        &PackSelection {
            mode: Some("survival".to_owned()),
            ..PackSelection::default()
        },
        true,
        &mut no_net,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        rt_survival.engine.script_catalog().unwrap().slug(),
        "survival"
    );
    assert_eq!(
        rt_survival
            .engine
            .script_catalog()
            .unwrap()
            .registrations()
            .unwrap()["decline"],
        90
    );
    assert!(rt_survival.engine.rules().units.contains_key("hover_tank"));
}

#[test]
fn lifecycle_diamond_promote_demote_and_empty_lock_stays_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("pack_home");
    let ref_c = "github:alice/community-units";
    let ref_b = "github:bob/survival";
    let mut gh = setup_diamond_mock(tmp.path());

    // 1. Init A, add B -> {A, B, C}.
    let _ = resolve_runtime_in(&home, &PackSelection::default(), true, &mut |u, m| {
        gh.fetch(u, m)
    })
    .unwrap();
    add_with_gh(&home, ref_b, &mut gh).unwrap();

    // 2. Remove B -> only A remains; re-add B, promote C, remove B -> A & C remain.
    assert_eq!(remove_pack(&home, "survival").unwrap().status, "removed");
    assert!(!home.join(PACKS_DIR).join("community-units").exists());
    add_with_gh(&home, ref_b, &mut gh).unwrap();
    assert_eq!(
        add_with_gh(&home, ref_c, &mut gh).unwrap().action,
        "promoted"
    );
    remove_pack(&home, "survival").unwrap();
    assert!(home.join(PACKS_DIR).join("community-units").is_dir());

    // 3. Remove A -> demoted; direct remove fails citing `community-units -> mechabellum`.
    let demote_a = remove_pack(&home, "mechabellum").unwrap();
    assert_eq!(demote_a.status, "demoted");
    assert!(
        demote_a
            .dependents
            .iter()
            .any(|d| d.contains("community-units -> mechabellum"))
    );
    let listed = list_packs(&home, true).unwrap();
    assert_eq!(
        listed
            .packs
            .iter()
            .find(|p| p.id == "mechabellum")
            .unwrap()
            .role,
        "dependency"
    );
    let err = remove_pack(&home, "mechabellum").unwrap_err();
    assert!(
        err.reason().contains("community-units -> mechabellum"),
        "{}",
        err.reason()
    );

    // 4. Remove C -> empty lock stays empty on restart.
    assert_eq!(
        remove_pack(&home, "community-units").unwrap().status,
        "removed"
    );
    let LockState::Present(lock) = read_lock_state(&home).unwrap() else {
        panic!("expected empty LockFile, got Missing");
    };
    assert!(lock.roots.is_empty() && lock.sources.is_empty());
    let err = resolve_runtime_in(&home, &PackSelection::default(), true, &mut no_net)
        .err()
        .expect("empty lock must stay empty");
    assert!(
        err.reason().contains("no packages are installed"),
        "{}",
        err.reason()
    );
}

#[test]
fn same_source_multi_subdir_downloads_once_and_reuses_pinned_rev_with_sha_check() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("pack_home");

    let dir_a = tmp.path().join("src_a");
    write_base_pack(&dir_a, "base", "standard");
    let dir_b = tmp.path().join("src_b");
    write_unit_ext_pack(
        &dir_b,
        "ext",
        "rail_tank",
        &[("base", "github:org/mono#packs/base")],
        &dir_a,
    );
    let dir_c = tmp.path().join("src_c");
    write_unit_ext_pack(
        &dir_c,
        "extra",
        "laser_drone",
        &[("base", "github:org/mono#packs/base")],
        &dir_a,
    );

    let mono_zip = tmp.path().join("mono.zip");
    write_test_zip(
        &mono_zip,
        &[
            ("mono-main/packs/base", &dir_a),
            ("mono-main/packs/ext", &dir_b),
            ("mono-main/packs/extra", &dir_c),
        ],
    );

    let mut gh = MockGitHub::default();
    gh.register_zip("org/mono", None, rev_hex(0xaa), &mono_zip);

    // Installing `ext` pulls BOTH `packs/ext` and `packs/base` from `github:org/mono`
    // in a single transaction -> EXACTLY ONE HEAD query and ONE ZIP download!
    add_pack_with(
        &home,
        "github:org/mono#packs/ext",
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::default(),
    )
    .unwrap();
    assert_eq!(gh.head_calls[&("org/mono".to_owned(), None)], 1);
    assert_eq!(gh.archive_calls[&("org/mono".to_owned(), rev_hex(0xaa))], 1);

    // Now advance HEAD on remote to 0xbb, then add `#packs/extra` from the SAME already-locked source:
    // MUST reuse old pinned rev 0xaa (NO HEAD query!) and verify SHA-256!
    gh.heads
        .insert(("org/mono".to_owned(), None), rev_hex(0xbb));
    add_pack_with(
        &home,
        "github:org/mono#packs/extra",
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::default(),
    )
    .unwrap();
    assert_eq!(
        gh.head_calls[&("org/mono".to_owned(), None)],
        1,
        "must not query HEAD for pinned source"
    );
    assert_eq!(gh.archive_calls[&("org/mono".to_owned(), rev_hex(0xaa))], 2);

    // Tamper archive bytes at the same pinned rev 0xaa -> SHA-256 mismatch refused!
    let before = snapshot_tree(&home);
    gh.archives
        .get_mut(&("org/mono".to_owned(), rev_hex(0xaa)))
        .unwrap()
        .push(0x00);
    let err = add_pack_with(
        &home,
        "github:org/mono#packs/other",
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::default(),
    )
    .unwrap_err();
    assert!(
        err.reason().contains("SHA-256 mismatch"),
        "{}",
        err.reason()
    );
    assert_eq!(
        snapshot_tree(&home),
        before,
        "failed add must leave home byte-for-byte unchanged"
    );
}

#[test]
fn local_snapshot_install_replace_update_and_conflict_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("pack_home");

    let base_src = tmp.path().join("base_src");
    write_base_pack(&base_src, "base", "standard");
    let base_zip = tmp.path().join("base.zip");
    write_test_zip(&base_zip, &[("repo-main", &base_src)]);

    let mut gh = MockGitHub::default();
    gh.register_zip("org/base", None, rev_hex(0x01), &base_zip);

    let local_src = tmp.path().join("local_mod");
    write_unit_ext_pack(
        &local_src,
        "my-mod",
        "unit_v1",
        &[("base", "github:org/base")],
        &base_src,
    );
    fs::write(local_src.join("notes.txt"), "old-file").unwrap();

    assert_eq!(
        add_with_gh(&home, local_src.to_str().unwrap(), &mut gh)
            .unwrap()
            .action,
        "added"
    );
    assert!(home.join("packs/my-mod/notes.txt").is_file());

    // Delete original source dir -> installed snapshot still works offline!
    fs::remove_dir_all(&local_src).unwrap();
    let rt = resolve_runtime_in(
        &home,
        &PackSelection {
            pack: Some("my-mod".to_owned()),
            ..PackSelection::default()
        },
        true,
        &mut no_net,
    )
    .unwrap()
    .unwrap();
    assert!(rt.engine.rules().units.contains_key("unit_v1"));
    drop(rt);

    // `pack update my-mod` refuses local snapshot; `pack update` refreshes remote dep only.
    let err =
        update_packs_with(&home, Some("my-mod"), &mut no_net, &FaultInjector::none()).unwrap_err();
    assert!(err.reason().contains("pack add"), "{}", err.reason());

    let packs = home.join(PACKS_DIR);
    let base_v2 = tmp.path().join("base_v2");
    write_base_pack(&base_v2, "base", "standard");
    let sniper = fs::read_to_string(base_v2.join("rules/entities/units/sniper.yaml")).unwrap();
    fs::write(
        base_v2.join("rules/entities/units/new_remote_unit.yaml"),
        sniper,
    )
    .unwrap();
    let base_zip_v2 = tmp.path().join("base_v2.zip");
    write_test_zip(&base_zip_v2, &[("repo-main", &base_v2)]);
    gh.register_zip("org/base", None, rev_hex(0x02), &base_zip_v2);

    let upd = update_packs_with(
        &home,
        None,
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::none(),
    )
    .unwrap();
    assert_eq!(upd.updated_sources["github:org/base"].rev, rev_hex(0x02));
    assert!(packs.join("my-mod/notes.txt").is_file());
    assert!(
        packs
            .join("base/rules/entities/units/new_remote_unit.yaml")
            .is_file()
    );
}

#[test]
fn local_snapshot_replace_from_zip_clears_stale_files_and_rejects_remote_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("pack_home");
    let packs = home.join(PACKS_DIR);

    let base_src = tmp.path().join("base_src");
    write_base_pack(&base_src, "base", "standard");
    let base_zip = tmp.path().join("base.zip");
    write_test_zip(&base_zip, &[("repo-main", &base_src)]);
    let mut gh = MockGitHub::default();
    gh.register_zip("org/base", None, rev_hex(0x01), &base_zip);

    let local_v1 = tmp.path().join("local_mod_v1");
    write_unit_ext_pack(
        &local_v1,
        "my-mod",
        "unit_v1",
        &[("base", "github:org/base")],
        &base_src,
    );
    fs::write(local_v1.join("notes.txt"), "old-file").unwrap();
    add_with_gh(&home, local_v1.to_str().unwrap(), &mut gh).unwrap();

    // Re-add local snapshot from ZIP with `unit_v2` and no `notes.txt` -> old file disappears!
    let local_v2 = tmp.path().join("local_mod_v2");
    write_unit_ext_pack(
        &local_v2,
        "my-mod",
        "unit_v2",
        &[("base", "github:org/base")],
        &base_src,
    );
    let local_zip = tmp.path().join("mods.zip");
    write_test_zip(&local_zip, &[("packs/my-mod", &local_v2)]);
    let zip_arg = format!("{}#packs/my-mod", local_zip.display());

    let readd = add_pack_with(&home, &zip_arg, &mut no_net, &FaultInjector::none()).unwrap();
    assert_eq!(readd.action, "replaced");
    assert!(!packs.join("my-mod/notes.txt").exists());
    assert!(
        packs
            .join("my-mod/rules/entities/units/unit_v2.yaml")
            .is_file()
    );
    assert!(
        !packs
            .join("my-mod/rules/entities/units/unit_v1.yaml")
            .exists()
    );

    // Local vs remote conflict on same ID `base` is refused without mutating environment!
    let before = snapshot_tree(&home);
    let conflict_err = add_pack_with(
        &home,
        base_src.to_str().unwrap(),
        &mut no_net,
        &FaultInjector::none(),
    )
    .unwrap_err();
    assert!(
        conflict_err.reason().contains("source conflict"),
        "{}",
        conflict_err.reason()
    );
    assert_eq!(snapshot_tree(&home), before);
}

#[test]
fn crash_recovery_fault_injection_covers_all_phases_and_unchanged_lock_reinstall() {
    let tmp = tempfile::tempdir().unwrap();
    let base_v1 = tmp.path().join("v1");
    write_base_pack(&base_v1, "demo", "standard");
    fs::write(base_v1.join("marker.txt"), "v1").unwrap();

    let base_v2 = tmp.path().join("v2");
    write_base_pack(&base_v2, "demo", "standard");
    fs::write(base_v2.join("marker.txt"), "v2").unwrap();

    let mut no_net = |u: &str, _: u64| Err(Failure::failed(format!("unexpected net {u}")));

    // 1. First install crash at every pre-commit fault point rolls back to clean Missing state;
    //    post-commit fault point completes cleanly to v1!
    for point in [
        FaultPoint::JournalPublishing,
        FaultPoint::BackupMoves,
        FaultPoint::DirPublish,
        FaultPoint::LockReplaceBeforeCommit,
        FaultPoint::CommitBeforeCleanup,
    ] {
        let home = tmp.path().join(format!("init_{point:?}"));
        let err = add_pack_with(
            &home,
            base_v1.to_str().unwrap(),
            &mut no_net,
            &FaultInjector {
                fail_at: Some(point),
            },
        )
        .unwrap_err();
        assert!(err.reason().contains("injected crash"));
        assert!(home.join(TX_DIR).exists());

        // Next read triggers automatic recovery!
        let listed = list_packs(&home, false).unwrap();
        assert!(!home.join(TX_DIR).exists());
        if point == FaultPoint::CommitBeforeCleanup {
            assert_eq!(listed.packs.len(), 1);
            assert_eq!(
                fs::read_to_string(home.join("packs/demo/marker.txt")).unwrap(),
                "v1"
            );
        } else {
            assert_eq!(listed.packs.len(), 0);
            assert_eq!(read_lock_state(&home).unwrap(), LockState::Missing);
            assert!(!home.join("packs/demo").exists());
        }
    }

    // 2. Same-ID local reinstall (packs.lock bytes are IDENTICAL before & after!):
    //    Pre-commit crash MUST restore v1 contents; post-commit crash MUST keep v2 contents!
    for point in [
        FaultPoint::JournalPublishing,
        FaultPoint::BackupMoves,
        FaultPoint::DirPublish,
        FaultPoint::LockReplaceBeforeCommit,
        FaultPoint::CommitBeforeCleanup,
    ] {
        let home = tmp.path().join(format!("reinstall_{point:?}"));
        add_pack_with(
            &home,
            base_v1.to_str().unwrap(),
            &mut no_net,
            &FaultInjector::default(),
        )
        .unwrap();
        let lock_before = fs::read(home.join(LOCK_FILE)).unwrap();

        let _ = add_pack_with(
            &home,
            base_v2.to_str().unwrap(),
            &mut no_net,
            &FaultInjector {
                fail_at: Some(point),
            },
        )
        .unwrap_err();

        // Simulate recovery running twice (idempotency check).
        recover_if_needed(&home).unwrap();
        recover_if_needed(&home).unwrap();

        assert_eq!(fs::read(home.join(LOCK_FILE)).unwrap(), lock_before);
        let marker = fs::read_to_string(home.join("packs/demo/marker.txt")).unwrap();
        if point == FaultPoint::CommitBeforeCleanup {
            assert_eq!(marker, "v2", "committed reinstall must keep v2");
        } else {
            assert_eq!(marker, "v1", "uncommitted reinstall must roll back to v1");
        }
    }

    // 3. Corrupted journal halts safely without deleting user data.
    let corrupt_home = tmp.path().join("corrupt_journal");
    add_pack_with(
        &corrupt_home,
        base_v1.to_str().unwrap(),
        &mut no_net,
        &FaultInjector::default(),
    )
    .unwrap();
    fs::create_dir_all(corrupt_home.join(TX_DIR)).unwrap();
    fs::write(corrupt_home.join(TX_DIR).join("journal"), "{not-valid-json").unwrap();
    let err = list_packs(&corrupt_home, false).unwrap_err();
    assert!(
        err.reason().contains("corrupted transaction journal"),
        "{}",
        err.reason()
    );
    assert!(corrupt_home.join("packs/demo/marker.txt").is_file());
}

#[test]
fn ephemeral_pack_and_override_input_zero_lock_zero_fetch_and_diamond_rewrite() {
    let tmp = tempfile::tempdir().unwrap();
    let empty_home = tmp.path().join("never_created_home");

    let local_a = tmp.path().join("local_a");
    write_base_pack(&local_a, "mechabellum", "standard");
    let local_c = tmp.path().join("local_c");
    write_unit_ext_pack(
        &local_c,
        "community-units",
        "override_unit",
        &[("mechabellum", "github:fork/mechcore/dev#packs/mechabellum")],
        &local_a,
    );
    let local_b = tmp.path().join("local_b");
    write_mode_ext_pack(
        &local_b,
        "survival",
        "survival",
        65,
        &[
            ("mechabellum", "github:qbisi/mechcore#packs/mechabellum"),
            ("community-units", "github:alice/community-units"),
        ],
        &local_a,
    );

    // With `--override-input` for both `mechabellum` and `community-units`, ZERO network
    // calls occur, ZERO lock/pack_home files are created, and conflict disappears!
    let rt = resolve_runtime_in(
        &empty_home,
        &PackSelection {
            pack: Some(local_b.to_str().unwrap().to_owned()),
            mode: Some("survival".to_owned()),
            overrides: vec![
                (
                    "mechabellum".to_owned(),
                    local_a.to_str().unwrap().to_owned(),
                ),
                (
                    "community-units".to_owned(),
                    local_c.to_str().unwrap().to_owned(),
                ),
            ],
        },
        true,
        &mut no_net,
    )
    .unwrap()
    .unwrap();
    assert_eq!(rt.engine.script_catalog().unwrap().slug(), "survival");
    assert!(rt.engine.rules().units.contains_key("override_unit"));
    assert!(!empty_home.exists());
    drop(rt);

    // Bare ID fails in empty_home; unused and duplicate overrides are rejected.
    let err = resolve_runtime_in(
        &empty_home,
        &PackSelection {
            pack: Some("survival".to_owned()),
            ..PackSelection::default()
        },
        true,
        &mut no_net,
    )
    .err()
    .unwrap();
    assert!(err.reason().contains("not installed"), "{}", err.reason());

    let err = resolve_runtime_in(
        &empty_home,
        &PackSelection {
            pack: Some(local_a.to_str().unwrap().to_owned()),
            overrides: vec![("ghost".to_owned(), local_c.to_str().unwrap().to_owned())],
            ..PackSelection::default()
        },
        true,
        &mut no_net,
    )
    .err()
    .unwrap();
    assert!(err.reason().contains("ghost"), "{}", err.reason());

    let err = resolve_runtime_in(
        &empty_home,
        &PackSelection {
            pack: Some(local_b.to_str().unwrap().to_owned()),
            overrides: vec![
                (
                    "mechabellum".to_owned(),
                    local_a.to_str().unwrap().to_owned(),
                ),
                (
                    "mechabellum".to_owned(),
                    local_a.to_str().unwrap().to_owned(),
                ),
            ],
            ..PackSelection::default()
        },
        true,
        &mut no_net,
    )
    .err()
    .unwrap();
    assert!(
        err.reason().contains("duplicate --override-input"),
        "{}",
        err.reason()
    );
}

#[test]
fn detects_legacy_v1_store_without_modifying_existing_files() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("legacy_home");
    fs::create_dir_all(home.join("packs")).unwrap();
    fs::write(
        home.join("packs/packs.lock"),
        r#"{"version":1,"inputs":{"github:qbisi/mechcore":{"rev":"0000000000000000000000000000000000000000","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}}"#,
    )
    .unwrap();
    let before = snapshot_tree(&home);
    let err = list_packs(&home, false).unwrap_err();
    assert!(err.reason().contains("legacy v1"), "{}", err.reason());
    assert_eq!(snapshot_tree(&home), before);
}

#[test]
fn shared_read_lock_blocks_concurrent_writer_until_reader_finishes_lazy_assets() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("concurrent_home");

    let v1 = tmp.path().join("v1");
    write_base_pack(&v1, "demo", "standard");
    let v2 = tmp.path().join("v2");
    write_base_pack(&v2, "demo", "standard");
    fs::write(
        v2.join("assets/i18n/en.yaml"),
        "units:\n  sniper:\n    name: Updated Sniper V2\n",
    )
    .unwrap();

    let mut no_net = |u: &str, _: u64| Err(Failure::failed(format!("unexpected net {u}")));
    add_pack_with(
        &home,
        v1.to_str().unwrap(),
        &mut no_net,
        &FaultInjector::default(),
    )
    .unwrap();

    // Reader opens LoadedRuntime (holding shared lock), does NOT load assets yet.
    let reader = resolve_runtime_in(&home, &PackSelection::default(), true, &mut no_net)
        .unwrap()
        .unwrap();

    let writer_finished = Arc::new(Mutex::new(false));
    let wf = Arc::clone(&writer_finished);
    let home_w = home.clone();
    let v2_str = v2.to_str().unwrap().to_owned();
    let writer = std::thread::spawn(move || {
        let mut nn = |u: &str, _: u64| Err(Failure::failed(format!("unexpected net {u}")));
        add_pack_with(&home_w, &v2_str, &mut nn, &FaultInjector::default()).unwrap();
        *wf.lock().unwrap() = true;
    });

    // Give writer time to block on the exclusive lock.
    std::thread::sleep(std::time::Duration::from_millis(80));
    assert!(
        !*writer_finished.lock().unwrap(),
        "writer must wait while reader holds shared lock"
    );

    // Reader now lazily loads assets — must still see consistent v1 generation!
    let assets_v1 = reader.engine.load_assets().unwrap().unwrap();
    assert_eq!(assets_v1.i18n["en"]["units"]["sniper"]["name"], "Sniper");

    // Release reader -> writer unblocks and commits v2!
    drop(reader);
    writer.join().unwrap();
    assert!(*writer_finished.lock().unwrap());

    let reader2 = resolve_runtime_in(&home, &PackSelection::default(), true, &mut no_net)
        .unwrap()
        .unwrap();
    let assets_v2 = reader2.engine.load_assets().unwrap().unwrap();
    assert_eq!(
        assets_v2.i18n["en"]["units"]["sniper"]["name"],
        "Updated Sniper V2"
    );
}

#[test]
fn targeted_update_preserves_other_sources_reports_co_sourced_and_rolls_back_on_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("pack_home");

    let dir_a = tmp.path().join("src_a");
    write_base_pack(&dir_a, "base", "standard");
    let dir_b = tmp.path().join("src_b");
    write_unit_ext_pack(
        &dir_b,
        "ext",
        "unit_a",
        &[("base", "github:org/mono#packs/base")],
        &dir_a,
    );
    let dir_c = tmp.path().join("src_c");
    write_unit_ext_pack(
        &dir_c,
        "other",
        "unit_c",
        &[("base", "github:org/mono#packs/base")],
        &dir_a,
    );

    let mono_v1 = tmp.path().join("mono_v1.zip");
    write_test_zip(
        &mono_v1,
        &[("m/packs/base", &dir_a), ("m/packs/ext", &dir_b)],
    );
    let other_v1 = tmp.path().join("other_v1.zip");
    write_test_zip(&other_v1, &[("o", &dir_c)]);

    let mut gh = MockGitHub::default();
    gh.register_zip("org/mono", None, rev_hex(0x11), &mono_v1);
    gh.register_zip("org/other", None, rev_hex(0x22), &other_v1);

    add_pack_with(
        &home,
        "github:org/mono#packs/ext",
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::none(),
    )
    .unwrap();
    add_pack_with(
        &home,
        "github:org/other",
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::none(),
    )
    .unwrap();

    // Publish new revs for BOTH sources, then run targeted `update ext`:
    // only `github:org/mono` should move, `github:org/other` must remain pinned at 0x22,
    // and `affected_packs` must name both co-sourced `base` and `ext`!
    let mono_v2 = tmp.path().join("mono_v2.zip");
    fs::write(dir_b.join("updated.txt"), "v2").unwrap();
    write_test_zip(
        &mono_v2,
        &[("m/packs/base", &dir_a), ("m/packs/ext", &dir_b)],
    );
    gh.register_zip("org/mono", None, rev_hex(0x33), &mono_v2);
    gh.register_zip("org/other", None, rev_hex(0x44), &other_v1);

    let upd = update_packs_with(
        &home,
        Some("ext"),
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::none(),
    )
    .unwrap();
    assert_eq!(
        upd.updated_sources
            .get("github:org/mono")
            .map(|s| s.rev.as_str()),
        Some(rev_hex(0x33).as_str())
    );
    assert!(!upd.updated_sources.contains_key("github:org/other"));
    assert_eq!(
        upd.affected_packages,
        vec!["base".to_owned(), "ext".to_owned()]
    );
    let LockState::Present(lock) = read_lock_state(&home).unwrap() else {
        panic!()
    };
    assert_eq!(lock.sources["github:org/other"].rev, rev_hex(0x22));

    // Failed update (broken manifest at new rev) must leave home byte-for-byte unchanged!
    let before = snapshot_tree(&home);
    let broken_dir = tmp.path().join("broken_other");
    write_files(
        &broken_dir,
        &[("pack.yaml", "schema_version: 3\nid: wrong_id\n")],
    );
    let broken_zip = tmp.path().join("broken.zip");
    write_test_zip(&broken_zip, &[("o", &broken_dir)]);
    gh.register_zip("org/other", None, rev_hex(0x55), &broken_zip);
    let err = update_packs_with(
        &home,
        Some("other"),
        &mut |u, m| gh.fetch(u, m),
        &FaultInjector::none(),
    )
    .unwrap_err();
    assert!(err.reason().contains("wrong_id"), "{}", err.reason());
    assert_eq!(snapshot_tree(&home), before);
}

#[test]
fn ephemeral_github_reuses_locked_rev_and_fetches_new_source_without_mutating_home() {
    let tmp = tempfile::tempdir().unwrap();
    let dir_a = tmp.path().join("src_a");
    write_base_pack(&dir_a, "base", "custom_only");
    let dir_b = tmp.path().join("src_b");
    write_unit_ext_pack(
        &dir_b,
        "ext",
        "unit_b",
        &[("base", "github:org/mono#packs/base")],
        &dir_a,
    );
    let dir_c = tmp.path().join("src_c");
    write_unit_ext_pack(
        &dir_c,
        "brand-new",
        "unit_n",
        &[("base", "github:org/mono#packs/base")],
        &dir_a,
    );

    let mono_zip = tmp.path().join("mono.zip");
    write_test_zip(
        &mono_zip,
        &[("m/packs/base", &dir_a), ("m/packs/ext", &dir_b)],
    );
    let new_zip = tmp.path().join("new.zip");
    write_test_zip(&new_zip, &[("n", &dir_c)]);

    let mut gh = MockGitHub::default();
    gh.register_zip("org/mono", None, rev_hex(0x11), &mono_zip);
    gh.register_zip("org/new", None, rev_hex(0x99), &new_zip);

    let home = tmp.path().join("home");
    add_with_gh(&home, "github:org/mono#packs/base", &mut gh).unwrap();
    let snap_installed = snapshot_tree(&home);

    // Missing default `standard` mode leaves pure-fight engine usable, while
    // requiring a mode refuses cleanly without silent fallback to `custom_only`.
    let rt_base = resolve_runtime_in(&home, &PackSelection::default(), true, &mut no_net)
        .unwrap()
        .unwrap();
    let mode_err = rt_base.engine.script_catalog().unwrap_err();
    assert!(
        mode_err.to_string().contains("standard") && mode_err.to_string().contains("custom_only")
    );
    drop(rt_base);

    // Ephemeral `--pack github:org/mono#packs/ext` reuses locked rev 0x11 (zero new HEAD call!)
    gh.heads
        .insert(("org/mono".to_owned(), None), rev_hex(0x77));
    let rt_ext = resolve_runtime_in(
        &home,
        &PackSelection {
            pack: Some("github:org/mono#packs/ext".to_owned()),
            mode: Some("custom_only".to_owned()),
            overrides: Vec::new(),
        },
        true,
        &mut |u, m| gh.fetch(u, m),
    )
    .unwrap()
    .unwrap();
    assert!(rt_ext.engine.rules().units.contains_key("unit_b"));
    assert_eq!(gh.head_calls[&("org/mono".to_owned(), None)], 1);
    drop(rt_ext);
    assert_eq!(snapshot_tree(&home), snap_installed);

    // Ephemeral `--pack github:org/new` resolves HEAD temporarily while reusing installed `base`.
    let rt_new = resolve_runtime_in(
        &home,
        &PackSelection {
            pack: Some("github:org/new".to_owned()),
            mode: Some("custom_only".to_owned()),
            overrides: Vec::new(),
        },
        true,
        &mut |u, m| gh.fetch(u, m),
    )
    .unwrap()
    .unwrap();
    assert!(rt_new.engine.rules().units.contains_key("unit_n"));
    drop(rt_new);
    assert_eq!(snapshot_tree(&home), snap_installed);
}

#[test]
fn override_input_rejects_wrong_id_and_post_override_cycle_and_remove_recovers_from_crash() {
    let tmp = tempfile::tempdir().unwrap();
    let dir_a = tmp.path().join("src_a");
    write_base_pack(&dir_a, "base", "standard");
    let dir_b = tmp.path().join("src_b");
    write_unit_ext_pack(
        &dir_b,
        "ext",
        "unit_b",
        &[("base", "github:org/mono#packs/base")],
        &dir_a,
    );

    let home = tmp.path().join("home");
    add_pack_with(
        &home,
        dir_a.to_str().unwrap(),
        &mut no_net,
        &FaultInjector::none(),
    )
    .unwrap();
    let snap_installed = snapshot_tree(&home);

    let wrong_dir = tmp.path().join("wrong_override");
    write_base_pack(&wrong_dir, "wrong_pkg", "standard");
    let err = resolve_runtime_in(
        &home,
        &PackSelection {
            pack: Some(dir_b.to_str().unwrap().to_owned()),
            mode: None,
            overrides: vec![("base".to_owned(), wrong_dir.to_str().unwrap().to_owned())],
        },
        true,
        &mut no_net,
    )
    .err()
    .unwrap();
    assert!(err.reason().contains("wrong_pkg"), "{}", err.reason());

    let cyc_dir = tmp.path().join("cyc_override");
    write_unit_ext_pack(
        &cyc_dir,
        "base",
        "unit_cyc",
        &[("ext", "github:org/mono#packs/ext")],
        &dir_a,
    );
    let err = resolve_runtime_in(
        &home,
        &PackSelection {
            pack: Some(dir_b.to_str().unwrap().to_owned()),
            mode: None,
            overrides: vec![("base".to_owned(), cyc_dir.to_str().unwrap().to_owned())],
        },
        true,
        &mut no_net,
    )
    .err()
    .unwrap();
    assert!(err.reason().contains("cycle"), "{}", err.reason());
    assert_eq!(snapshot_tree(&home), snap_installed);

    // Crash during `remove_pack` pre-commit rolls back; post-commit completes removal.
    let _ = remove_pack_with(
        &home,
        "base",
        &FaultInjector {
            fail_at: Some(FaultPoint::BackupMoves),
        },
    )
    .unwrap_err();
    recover_if_needed(&home).unwrap();
    assert_eq!(snapshot_tree(&home), snap_installed);
    let _ = remove_pack_with(
        &home,
        "base",
        &FaultInjector {
            fail_at: Some(FaultPoint::CommitBeforeCleanup),
        },
    )
    .unwrap_err();
    recover_if_needed(&home).unwrap();
    assert!(!home.join(PACKS_DIR).join("base").exists());
}
