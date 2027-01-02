use super::*;

fn sandbox_dir() -> &'static Path {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let tmp = tempfile::tempdir().expect("tempdir");
        crate::testing::write_sandbox_dir(tmp.path()).expect("write sandbox dir");
        tmp
    })
    .path()
}

fn write_pack(root: &Path, name: &str, manifest: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).expect("mkdir pack");
    fs::write(dir.join("pack.yaml"), manifest).expect("write manifest");
    for (rel, body) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        fs::write(path, body).expect("write file");
    }
    dir
}

#[test]
fn mode_documentation_is_excluded_from_rules_and_fingerprint() {
    let tmp = tempfile::tempdir().unwrap();
    crate::testing::write_sandbox_dir(tmp.path()).unwrap();
    let mode = tmp.path().join("modes/standard");
    let before = ModPack::load(tmp.path()).unwrap();
    fs::write(mode.join("mode.md"), "# Mode rules").unwrap();
    let after = ModPack::load(tmp.path()).unwrap();
    assert_eq!(before.fingerprint, after.fingerprint);
    assert_eq!(
        before.rules.modes["standard"].scripts,
        after.rules.modes["standard"].scripts
    );
    fs::write(mode.join("other.md"), "# Unexpected").unwrap();
    let error = ModPack::load(tmp.path()).unwrap_err();
    assert!(error.contains("unexpected mode file"), "{error}");
}

#[test]
fn loads_sandbox_pack_and_decouples_manifest_v3_from_rules_v2() {
    let pack = ModPack::load(sandbox_dir()).expect("sandbox pack loads cleanly");
    assert_eq!(pack.manifest.schema_version, 3);
    assert_eq!(pack.rules.schema_version, 2);
    assert_eq!(pack.manifest.id, "reference");
    assert_eq!(pack.compat_build.as_deref(), Some("1.0.0"));
    assert_eq!(pack.fingerprint.len(), 64);
    assert!(pack.native_ids.is_none());
    assert!(pack.has_assets());
    assert!(pack.rules.modes.contains_key("standard"));

    // Standalone rules JSON requires schema_version 2.
    let rules_json = serde_json::to_string(pack.rules.as_ref()).unwrap();
    let inline = ModPack::from_json(None, &rules_json).unwrap();
    assert_eq!(inline.fingerprint, pack.fingerprint);
    assert_eq!(inline.compat_build, None);

    // Providing manifest v3 alongside rules v2 succeeds without injecting v3 into rules.
    let manifest_json = r#"{"schema_version":3,"id":"inline-v3","compat_build":"1.0.0"}"#;
    let with_manifest = ModPack::from_json(Some(manifest_json), &rules_json).unwrap();
    assert_eq!(with_manifest.manifest.schema_version, 3);
    assert_eq!(with_manifest.rules.schema_version, 2);
    assert_eq!(with_manifest.compat_build.as_deref(), Some("1.0.0"));
    assert_eq!(with_manifest.fingerprint, pack.fingerprint);

    // Missing schema_version on standalone PackRules::from_json fails closed.
    let mut no_ver: Value = serde_json::from_str(&rules_json).unwrap();
    no_ver.as_object_mut().unwrap().remove("schema_version");
    assert!(PackRules::from_json(&no_ver.to_string()).is_err());
    assert!(ModPack::from_json(None, &no_ver.to_string()).is_err());
}

#[test]
fn manifest_enforces_four_fields_and_github_only_dependencies() {
    let valid = PackManifest::from_yaml(
        "pack.yaml",
        "schema_version: 3\nid: survival\ndependencies:\n  base-pack: github:org/core#packs/base\n  community-units: github:alice/community-units\n",
    )
    .unwrap();
    assert_eq!(valid.id, "survival");
    assert_eq!(valid.compat_build, None);
    assert_eq!(valid.dependencies.len(), 2);

    // Reject obsolete v2 / extra fields and wrong schema_version.
    for bad_yaml in [
        "schema_version: 2\nid: legacy\n",
        "schema_version: 3\nid: bad\nversion: \"1.0.0\"\n",
        "schema_version: 3\nid: bad\nkind: overlay\n",
        "schema_version: 3\nid: bad\nextends: reference\n",
        "schema_version: 3\nid: bad\nname:\n  en: Bad\n",
        "schema_version: 3\nid: bad\ndescription: nope\n",
        "schema_version: 3\nid: bad\ncapabilities:\n  - builtin_v2\n",
        "schema_version: 3\nid: bad\nrules_dir: rules\n",
        "schema_version: 3\nid: bad\nrules_file: rules.json\n",
        "schema_version: 3\nid: bad\ncompat_dir: compat\n",
        "schema_version: 3\nid: bad\nassets_manifest: assets/manifest.yaml\n",
        "schema_version: 3\nid: BadUpper\n",
        "schema_version: 3\nid: -leading-dash\n",
        "schema_version: 3\nid: ok\ncompat_build: \"\"\n",
    ] {
        assert!(
            PackManifest::from_yaml("pack.yaml", bad_yaml).is_err(),
            "should reject:\n{bad_yaml}"
        );
    }

    // Reject non-GitHub dependency values in pack.yaml.
    for bad_dep in [
        "base-pack",
        "./base-pack",
        "../base-pack",
        "/abs/base-pack",
        "path:./base-pack",
        "local:base-pack",
        "file:///tmp/pack.zip",
        "https://example.com/pack.zip",
        "pack.zip",
    ] {
        let yaml = format!("schema_version: 3\nid: ext\ndependencies:\n  dep: \"{bad_dep}\"\n");
        assert!(
            PackManifest::from_yaml("pack.yaml", &yaml).is_err(),
            "should reject dependency {bad_dep:?}"
        );
    }
}

#[test]
fn closure_assembly_combines_disjoint_extensions_and_inherits_compat_build() {
    let tmp = tempfile::tempdir().unwrap();
    let sniper_yaml =
        fs::read_to_string(sandbox_dir().join("rules/entities/units/sniper.yaml")).unwrap();
    let ext_units = write_pack(
        tmp.path(),
        "community-units",
        "schema_version: 3\nid: community-units\ndependencies:\n  reference: github:example/ref\n",
        &[("rules/entities/units/railgunner.yaml", &sniper_yaml)],
    );
    let ext_mode = write_pack(
        tmp.path(),
        "survival",
        "schema_version: 3\nid: survival\ndependencies:\n  reference: github:example/ref\n  community-units: github:alice/community-units\n",
        &[(
            "modes/survival/mode.star",
            "def initialize(mode):\n    pass\n",
        )],
    );
    let ext_assets = write_pack(
        tmp.path(),
        "bonus-assets",
        "schema_version: 3\nid: bonus-assets\n",
        &[
            (
                "assets/manifest.yaml",
                "schema_version: 1\nfiles:\n  banner: banner.png\n",
            ),
            ("assets/banner.png", "PNG"),
        ],
    );

    let assembled = ModPack::load_closure(&[
        sandbox_dir(),
        ext_units.as_path(),
        ext_mode.as_path(),
        ext_assets.as_path(),
    ])
    .expect("disjoint closure assembles");

    assert_eq!(assembled.manifest.id, "bonus-assets");
    assert_eq!(assembled.packages.len(), 4);
    assert_eq!(assembled.compat_build.as_deref(), Some("1.0.0"));
    assert!(assembled.rules.units.contains_key("sniper"));
    assert!(assembled.rules.units.contains_key("railgunner"));
    assert!(assembled.rules.modes.contains_key("standard"));
    assert!(assembled.rules.modes.contains_key("survival"));
    assert!(assembled.has_assets());
    let assets = assembled.load_assets().unwrap().unwrap();
    assert_eq!(
        assets
            .read_file("bonus-assets", "assets/banner.png")
            .unwrap(),
        b"PNG"
    );

    // Conflicting compat_build across closure is rejected.
    let mismatch_build = write_pack(
        tmp.path(),
        "mismatch-build",
        "schema_version: 3\nid: mismatch-build\ncompat_build: \"2.0.0\"\n",
        &[],
    );
    let err = ModPack::load_closure(&[sandbox_dir(), mismatch_build.as_path()]).unwrap_err();
    assert!(err.contains("conflicting compat_build"), "{err}");
}

#[test]
fn closure_assembly_rejects_entity_behavior_mode_world_and_compat_conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let sniper_yaml =
        fs::read_to_string(sandbox_dir().join("rules/entities/units/sniper.yaml")).unwrap();

    // 1. Duplicate unit
    let dup_unit = write_pack(
        tmp.path(),
        "dup_unit",
        "schema_version: 3\nid: dup-unit\n",
        &[("rules/entities/units/sniper.yaml", &sniper_yaml)],
    );
    let err = ModPack::load_closure(&[sandbox_dir(), dup_unit.as_path()]).unwrap_err();
    assert!(
        err.contains("duplicate unit")
            && err.contains("sniper")
            && err.contains("reference")
            && err.contains("dup-unit"),
        "{err}"
    );

    // 2. Duplicate world.yaml
    let world_yaml = fs::read_to_string(sandbox_dir().join("rules/world.yaml")).unwrap();
    let dup_world = write_pack(
        tmp.path(),
        "dup_world",
        "schema_version: 3\nid: dup-world\n",
        &[("rules/world.yaml", &world_yaml)],
    );
    let err = ModPack::load_closure(&[sandbox_dir(), dup_world.as_path()]).unwrap_err();
    assert!(err.contains("duplicate world rules"), "{err}");

    // 3. Duplicate behavior template
    let dup_beh = write_pack(
        tmp.path(),
        "dup_beh",
        "schema_version: 3\nid: dup-beh\n",
        &[(
            "rules/behaviors/proximity_stance.fsm",
            "skill\ninitial idle\nstate idle {}\n",
        )],
    );
    let err = ModPack::load_closure(&[sandbox_dir(), dup_beh.as_path()]).unwrap_err();
    assert!(
        err.contains("duplicate behavior template") && err.contains("proximity_stance"),
        "{err}"
    );

    // 4. Duplicate mode slug
    let dup_mode = write_pack(
        tmp.path(),
        "dup_mode",
        "schema_version: 3\nid: dup-mode\n",
        &[(
            "modes/standard/mode.star",
            "def initialize(mode):\n    pass\n",
        )],
    );
    let err = ModPack::load_closure(&[sandbox_dir(), dup_mode.as_path()]).unwrap_err();
    assert!(
        err.contains("duplicate mode") && err.contains("standard"),
        "{err}"
    );

    let obsolete = write_pack(
        tmp.path(),
        "obsolete",
        "schema_version: 3\nid: obsolete\n",
        &[("compat/aliases.yaml", "{}")],
    );
    let err = ModPack::load_closure(&[sandbox_dir(), obsolete.as_path()]).unwrap_err();
    assert!(err.contains("aliases.yaml"), "{err}");

    // 6. Null tombstone and delete-mode tombstone rejected
    let null_unit = write_pack(
        tmp.path(),
        "null_unit",
        "schema_version: 3\nid: null-unit\n",
        &[("rules/entities/units/ghost.yaml", "null\n")],
    );
    assert!(ModPack::load_closure(&[sandbox_dir(), null_unit.as_path()]).is_err());

    let mode_tombstone = write_pack(
        tmp.path(),
        "mode_tombstone",
        "schema_version: 3\nid: mode-tombstone\n",
        &[("modes/standard.star", "delete\n")],
    );
    assert!(ModPack::load_closure(&[sandbox_dir(), mode_tombstone.as_path()]).is_err());
}

#[test]
fn rejects_obsolete_files_and_inline_behavior_machines() {
    let tmp = tempfile::tempdir().unwrap();

    let legacy_json_manifest = write_pack(
        tmp.path(),
        "legacy_manifest",
        "schema_version: 3\nid: legacy-manifest\n",
        &[("pack.json", "{}")],
    );
    assert!(
        ModPack::load(&legacy_json_manifest)
            .unwrap_err()
            .contains("pack.json")
    );

    let legacy_beh = write_pack(
        tmp.path(),
        "legacy_beh",
        "schema_version: 3\nid: legacy-beh\n",
        &[("rules/behaviors/cloak.json", "{}")],
    );
    assert!(
        ModPack::load_closure(&[sandbox_dir(), legacy_beh.as_path()])
            .unwrap_err()
            .contains("<slug>.fsm")
    );

    let nested_beh = write_pack(
        tmp.path(),
        "nested_beh",
        "schema_version: 3\nid: nested-beh\n",
        &[(
            "rules/behaviors/movement/leap.fsm",
            "movement initial a state a {}\n",
        )],
    );
    assert!(
        ModPack::load_closure(&[sandbox_dir(), nested_beh.as_path()])
            .unwrap_err()
            .contains("unexpected subdirectory")
    );

    let legacy_mode_yaml = write_pack(
        tmp.path(),
        "legacy_mode_yaml",
        "schema_version: 3\nid: legacy-mode-yaml\n",
        &[
            (
                "modes/custom/mode.star",
                "def initialize(mode):\n    pass\n",
            ),
            ("modes/custom/economy.yaml", "a: 1\n"),
        ],
    );
    assert!(
        ModPack::load_closure(&[sandbox_dir(), legacy_mode_yaml.as_path()])
            .unwrap_err()
            .contains("obsolete YAML mode file")
    );
}

#[test]
fn scoped_catalog_reload_preserves_policy_and_changes_fingerprint() {
    let pack = crate::testing::TestPackBuilder::minimal().build();
    let mut root = pack.compiled_rules().export_json().unwrap();
    root["perks"] = serde_json::json!({"policy":{"scope":"global","mode_data":{"limit":3}}});
    for unit in root["units"].as_object_mut().unwrap().values_mut() {
        let fields = unit.as_object_mut().unwrap();
        fields.remove("technologies");
        fields.remove("variants");
    }
    for tower in root["structures"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .filter(|s| s["kind"] == "tower")
    {
        let fields = tower.as_object_mut().unwrap();
        for key in ["levels", "actions", "upgrades"] {
            fields.remove(key);
        }
        tower["destroyed_buff"]["name"] = Value::from("tower_loss_lv0");
        tower["destroyed_buff"]["duration"] = Value::from(9);
    }
    let load = |doc: &Value| ModPack::from_json(None, &doc.to_string());
    let original = load(&root).unwrap();
    let exported = original.compiled_rules().export_json().unwrap();
    assert_eq!(exported, root);
    assert_eq!(load(&exported).unwrap().fingerprint, original.fingerprint);
    root["perks"]["policy"]["mode_data"]["limit"] = Value::from(4);
    assert_ne!(load(&root).unwrap().fingerprint, original.fingerprint);
    root["units"]["melee"]["technologies"] = serde_json::json!({});
    assert!(load(&root).is_err());
}
