use super::*;

#[test]
fn github_references_validate_before_fetch() {
    for raw in [
        "github:foo",
        "github:/repo",
        "github:foo/..",
        "github:foo/repo/",
        "github:foo/repo/main?x",
        "github:foo/repo#",
        "github:foo/repo#/pack",
        "github:foo/repo#packs/../x",
        "github:foo/repo#x#y",
        "github:foo/repo#x\\y",
    ] {
        assert!(Source::parse(raw).is_err(), "{raw}");
    }
    let default = Source::parse(DEFAULT_PROFILE).unwrap();
    assert_eq!(default.repo, "qbisi/mechcore");
    assert_eq!(default.branch, None);
    assert!(default.dir.is_some());
    let feature = Source::parse("github:org/repo/feature/v2#base").unwrap();
    assert_eq!(feature.branch, Some("feature/v2"));
}

fn targets() -> [PathBuf; 2] {
    [
        "github:owner/repo/stable#packs/base".into(),
        "github:owner/repo/stable#overlays/art".into(),
    ]
}

fn server<'a>(
    rev: &'a str,
    bytes: &'a [u8],
) -> impl FnMut(&str, u64) -> Result<Vec<u8>, Failure> + 'a {
    let mut calls = 0;
    move |url, _| {
        calls += 1;
        match calls {
            1 => {
                assert_eq!(
                    url,
                    "https://api.github.com/repos/owner/repo/commits?per_page=1&sha=stable"
                );
                Ok(serde_json::json!([{"sha":rev}]).to_string().into_bytes())
            }
            2 => {
                assert_eq!(
                    url,
                    format!("https://github.com/owner/repo/archive/{rev}.zip")
                );
                Ok(bytes.to_vec())
            }
            _ => panic!("duplicate request for {url}"),
        }
    }
}

#[test]
fn one_pin_per_branch_updates_only_after_validation() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path();
    let file = store.join("packs.lock");
    let first = "a".repeat(40);
    let second = "b".repeat(40);
    let pins = resolve(
        store,
        &mut targets(),
        false,
        &mut server(&first, b"first"),
        |paths| {
            assert_eq!(
                mechcore_modpack::split_zip_path(&paths[0]).1,
                Some("packs/base")
            );
            assert_eq!(
                mechcore_modpack::split_zip_path(&paths[1]).1,
                Some("overlays/art")
            );
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(pins.len(), 1);
    let before = fs::read(&file).unwrap();
    resolve(
        store,
        &mut targets(),
        false,
        &mut |url, _| panic!("offline read fetched {url}"),
        |_| Ok(()),
    )
    .unwrap();
    assert!(
        resolve(
            store,
            &mut targets(),
            true,
            &mut server(&second, b"bad"),
            |_| Err(Failure::refused("invalid overlay"))
        )
        .is_err()
    );
    assert_eq!(fs::read(&file).unwrap(), before);
    resolve(
        store,
        &mut targets(),
        true,
        &mut server(&second, b"second"),
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(
        read_lock(&file).unwrap().inputs["github:owner/repo/stable"].rev,
        second
    );
}

#[test]
fn cache_recovery_never_moves_the_locked_revision() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path();
    let rev = "a".repeat(40);
    let pins = resolve(
        store,
        &mut targets(),
        false,
        &mut server(&rev, b"archive"),
        |_| Ok(()),
    )
    .unwrap();
    let path = cache_path(store, &pins["github:owner/repo/stable"].sha256);
    fs::remove_file(&path).unwrap();
    let mut fetch = |url: &str, _| {
        assert_eq!(
            url,
            format!("https://github.com/owner/repo/archive/{rev}.zip")
        );
        Ok(b"archive".to_vec())
    };
    assert!(
        resolve(
            store,
            &mut targets(),
            false,
            &mut |_, _| Ok(b"wrong".to_vec()),
            |_| Ok(())
        )
        .is_err()
    );
    resolve(store, &mut targets(), false, &mut fetch, |_| Ok(())).unwrap();
    fs::write(&path, b"corrupt").unwrap();
    assert!(
        resolve(
            store,
            &mut targets(),
            false,
            &mut |_, _| panic!("unexpected fetch"),
            |_| Ok(())
        )
        .is_err()
    );
}
