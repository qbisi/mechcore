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

fn write_overlay(root: &Path, name: &str, manifest: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).expect("mkdir overlay");
    fs::write(dir.join("pack.json"), manifest).expect("write manifest");
    for (rel, body) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir parent");
        }
        fs::write(path, body).expect("write file");
    }
    dir
}

fn ref_overlay_manifest(id: &str) -> String {
    format!(
        r#"{{"schema_version":{PACK_SCHEMA_VERSION},"kind":"overlay","id":"{id}","version":"1.0.0","extends":"reference"}}"#
    )
}

fn ref_overlay_manifest_with(id: &str, extra: &str) -> String {
    format!(
        r#"{{"schema_version":{PACK_SCHEMA_VERSION},"kind":"overlay","id":"{id}","version":"1.0.0","extends":"reference",{extra}}}"#
    )
}

#[cfg(feature = "mechabellum-tests")]
#[test]
fn loads_mechabellum_pack() {
    let pack = ModPack::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"))
        .expect("mechabellum pack loads cleanly");
    assert_eq!(pack.manifest.id, "mechabellum");
    assert_ne!(pack.manifest.effective_compat_build(), "");
    assert_eq!(pack.rules.units.len(), 35);
    let ids = crate::pack_rules::ResolvedIds::resolve(&pack.rules, pack.native_ids.as_deref())
        .expect("mechabellum pack resolves ids");
    let _ = crate::pack_rules::derive_semantic_bindings(&pack.rules, &ids);
}

#[test]
fn loads_reference_pack() {
    let pack = ModPack::load(sandbox_dir()).expect("reference pack loads cleanly");
    assert_eq!(
        (pack.manifest.id.as_str(), pack.manifest.version.as_str()),
        ("reference", "1.0.0")
    );
    assert_eq!(pack.fingerprint.len(), 64);
    assert!(pack.native_ids.is_none());
    let ids = crate::pack_rules::ResolvedIds::resolve(&pack.rules, None).unwrap();
    let _ = crate::pack_rules::derive_semantic_bindings(&pack.rules, &ids);
    assert_eq!(pack.rules.units.len(), 6);
    assert!(pack.rules.units.contains_key("trooper") && pack.rules.units.contains_key("sniper"));
}

#[test]
fn overlay_patches_unit_fields_and_deletes_with_null() {
    let tmp = tempfile::tempdir().unwrap();
    let overlay = write_overlay(
        tmp.path(),
        "balance_overlay",
        &ref_overlay_manifest_with("fast-sniper", r#""rules_dir":"rules""#),
        &[
            (
                "rules/entities/units/sniper.json",
                r#"{"max_life":2500,"move_speed":12}"#,
            ),
            (
                "rules/entities/units/guardian.json",
                r#"{"price":{"unlock_supply":null}}"#,
            ),
        ],
    );
    let base = ModPack::load(sandbox_dir()).unwrap();
    let overlaid = ModPack::load_with_overlays(sandbox_dir(), &[&overlay]).unwrap();

    assert_eq!(overlaid.overlays.len(), 1);
    assert_ne!(base.fingerprint, overlaid.fingerprint);
    assert_eq!(overlaid.rules.units["sniper"].max_life, 2500);
    assert_eq!(overlaid.rules.units["sniper"].move_speed, 12.0);
    assert!(base.rules.units["guardian"].price.unwrap().unlock_supply > 0);
    assert_eq!(
        overlaid.rules.units["guardian"]
            .price
            .unwrap()
            .unlock_supply,
        0
    );
    assert_eq!(
        overlaid.rules.units["sniper"]
            .main_skill()
            .unwrap()
            .2
            .static_base_damage(),
        base.rules.units["sniper"]
            .main_skill()
            .unwrap()
            .2
            .static_base_damage()
    );
    assert_eq!(
        overlaid.rules.units["trooper"].max_life,
        base.rules.units["trooper"].max_life
    );
    crate::pack_rules::ResolvedIds::resolve(&overlaid.rules, None).unwrap();
}

#[test]
fn rejects_overlay_with_mismatched_extends_or_unsupported_capability() {
    let tmp = tempfile::tempdir().unwrap();
    let bad_ext = write_overlay(
        tmp.path(),
        "wrong_extends",
        &format!(
            r#"{{"schema_version":{PACK_SCHEMA_VERSION},"kind":"overlay","id":"bad","version":"1.0.0","extends":"other","rules_dir":"rules"}}"#
        ),
        &[],
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&bad_ext])
            .unwrap_err()
            .contains("extends")
    );

    let empty = write_overlay(
        tmp.path(),
        "empty_overlay",
        &ref_overlay_manifest("empty"),
        &[],
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&empty])
            .unwrap_err()
            .contains("is empty")
    );
    assert!(
        LoadedAssets::load_with_overlays(sandbox_dir(), &[&empty])
            .unwrap_err()
            .contains("is empty")
    );

    let asset_only = PackManifest::from_json(&ref_overlay_manifest_with(
        "hd-skin",
        r#""assets_manifest":"assets/manifest.json""#,
    ))
    .unwrap();
    assert_eq!(
        (asset_only.kind, asset_only.assets_manifest.as_deref()),
        (PackKind::Overlay, Some("assets/manifest.json"))
    );

    let missing_rules = write_overlay(
        tmp.path(),
        "missing_rules",
        &ref_overlay_manifest_with("missing-rules", r#""rules_dir":"rules""#),
        &[],
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&missing_rules])
            .unwrap_err()
            .contains("missing overlay pack rules directory")
    );
    assert!(
        PackManifest::from_json(&format!(
            r#"{{"schema_version":{PACK_SCHEMA_VERSION},"id":"f","version":"1.0.0","capabilities":["fsm_v9"]}}"#
        ))
        .unwrap_err()
        .contains("unsupported pack capability")
    );
    assert!(
        PackManifest::from_json(r#"{"schema_version":1,"id":"legacy","version":"1.0.0"}"#)
            .unwrap_err()
            .contains("unsupported pack schema_version")
    );
}

#[test]
fn rejects_legacy_behaviors_capability_fields_and_subdirectories() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(
        PackManifest::from_json(&format!(
            r#"{{"schema_version":{PACK_SCHEMA_VERSION},"id":"l","version":"1.0.0","capabilities":["builtin_v2","behaviors_v2"]}}"#
        ))
        .unwrap_err()
        .contains("unsupported pack capability")
    );

    let legacy_beh = write_overlay(
        tmp.path(),
        "legacy_beh",
        &ref_overlay_manifest_with("legacy-beh", r#""rules_dir":"rules""#),
        &[("rules/behaviors/cloak.json", r#"{"machine":{}}"#)],
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&legacy_beh])
            .unwrap_err()
            .contains("unknown field `machine`")
    );

    let legacy_unit = write_overlay(
        tmp.path(),
        "legacy_unit",
        &ref_overlay_manifest_with("legacy-unit", r#""rules_dir":"rules""#),
        &[("rules/entities/units/sniper.json", r#"{"behaviors":[]}"#)],
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&legacy_unit])
            .unwrap_err()
            .contains("unknown field `behaviors`")
    );

    let bad_sub = write_overlay(tmp.path(), "bad_sub", &ref_overlay_manifest("bad-sub"), &[]);
    fs::create_dir_all(bad_sub.join("rules/behaviors/unknown_kind")).unwrap();
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&bad_sub])
            .unwrap_err()
            .contains("unexpected subdirectory")
    );

    let nested_move = write_overlay(
        tmp.path(),
        "nested_move",
        &ref_overlay_manifest("nested-move"),
        &[(
            "rules/behaviors/movement/leap.json",
            r#"{"kind":"movement","enter":0.5,"exit":0.5}"#,
        )],
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&nested_move])
            .unwrap_err()
            .contains("unexpected subdirectory \"movement\"")
    );
}

#[test]
fn movement_behavior_template_overlays_merge_delete_and_bind_units() {
    let tmp = tempfile::tempdir().unwrap();
    let leap_tpl = r#"{"kind":"movement","params":{"enter":"seconds","exit":"seconds","range":"meters"},"initial":"grounded","states":{"grounded":{},"leaping":{"phase":"transitioning","overlays":[{"type":"lock_agent"},{"type":"suspend_skills"}],"on_enter":[{"kind":"start_timer","duration":{"param":"enter"}},{"kind":"emit_event","event":"leap_start"}]},"airborne":{"phase":"active","export_states":["airborne"],"overlays":[{"type":"rvo_channel","channel":{"kind":"isolated","channel":"leap"}},{"type":"suppress_main_attack"}]},"landing":{"phase":"transitioning","overlays":[{"type":"lock_agent"},{"type":"suspend_skills"}],"on_enter":[{"kind":"start_timer","duration":{"param":"exit"}},{"kind":"emit_event","event":"land_start"}]}},"transitions":[{"from":"grounded","on":"enter_moving","to":"leaping"},{"from":"leaping","on":"timer_complete","to":"airborne"},{"from":"airborne","on":"leave_moving","to":"landing"},{"from":"landing","on":"timer_complete","to":"grounded"}],"exposed_actions":{"scale_leap":{"op":"scale_active_timer","allowed_on_event":"leap_start"}},"arrival":{"exit_range":{"param":"range"}}}"#;

    let add_move = write_overlay(
        tmp.path(),
        "add_move",
        &ref_overlay_manifest("add-move"),
        &[
            ("rules/behaviors/leap.json", leap_tpl),
            (
                "rules/entities/units/brawler.json",
                r#"{"locomotion":{"template":"leap","params":{"enter":0.5,"exit":1,"range":15}}}"#,
            ),
        ],
    );
    let patch_move = write_overlay(
        tmp.path(),
        "patch_move",
        &ref_overlay_manifest("patch-move"),
        &[(
            "rules/behaviors/leap.json",
            r#"{"states":{"airborne":{"overlays":[{"type":"rvo_channel","channel":{"kind":"isolated","channel":"leap"}},{"type":"visibility","visibility":"stealth"},{"type":"suppress_main_attack"}]}}}"#,
        )],
    );
    let delete_move = write_overlay(
        tmp.path(),
        "delete_move",
        &ref_overlay_manifest("delete-move"),
        &[("rules/behaviors/leap.json", "null")],
    );

    let base = ModPack::load(sandbox_dir()).unwrap();
    let with_move = ModPack::load_with_overlays(sandbox_dir(), &[&add_move]).unwrap();
    assert!(
        with_move
            .rules
            .behaviors
            .get("leap")
            .is_some_and(|t| t.as_movement().is_some())
    );
    assert!(
        with_move
            .behaviors
            .movement_templates()
            .contains_key("leap")
            && !with_move.behaviors.templates().contains_key("leap")
    );
    assert_ne!(base.fingerprint, with_move.fingerprint);
    let resolved = with_move
        .rules
        .resolve_unit_locomotion("brawler")
        .unwrap()
        .unwrap();
    assert_eq!(
        (resolved.active_visibility(), resolved.exit_range()),
        (None, Some(15.0))
    );

    let patched = ModPack::load_with_overlays(sandbox_dir(), &[&add_move, &patch_move]).unwrap();
    assert_ne!(with_move.fingerprint, patched.fingerprint);
    assert_eq!(
        patched
            .rules
            .resolve_unit_locomotion("brawler")
            .unwrap()
            .unwrap()
            .active_visibility(),
        Some(crate::pack_rules::LocomotionVisibility::Stealth)
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&add_move, &delete_move])
            .unwrap_err()
            .contains("unknown movement behavior template")
    );
}

#[test]
fn typed_behavior_template_overlays_merge_delete_and_affect_fingerprint() {
    let tmp = tempfile::tempdir().unwrap();
    let add_tpl = write_overlay(
        tmp.path(),
        "add_tpl",
        &ref_overlay_manifest("add-tpl"),
        &[(
            "rules/behaviors/custom_stance.json",
            r#"{"params":{"bonus":"rate"},"initial":"ready","states":{"ready":{"overlays":[{"type":"stat_modifiers","damage_rate":{"param":"bonus"}}]}},"transitions":[]}"#,
        )],
    );
    let patch_tpl = write_overlay(
        tmp.path(),
        "patch_tpl",
        &ref_overlay_manifest("patch-tpl"),
        &[(
            "rules/behaviors/custom_stance.json",
            r#"{"emp_policy":"reset"}"#,
        )],
    );
    let delete_tpl = write_overlay(
        tmp.path(),
        "delete_tpl",
        &ref_overlay_manifest("delete-tpl"),
        &[("rules/behaviors/custom_stance.json", "null")],
    );
    let delete_used = write_overlay(
        tmp.path(),
        "delete_used",
        &ref_overlay_manifest("delete-used"),
        &[("rules/behaviors/dynamic_rvo_spacing.json", "null")],
    );

    let base = ModPack::load(sandbox_dir()).unwrap();
    let with_tpl = ModPack::load_with_overlays(sandbox_dir(), &[&add_tpl]).unwrap();
    assert!(
        with_tpl.rules.behaviors.contains_key("custom_stance")
            && base.fingerprint != with_tpl.fingerprint
    );

    let patched = ModPack::load_with_overlays(sandbox_dir(), &[&add_tpl, &patch_tpl]).unwrap();
    assert_eq!(
        patched.rules.behaviors["custom_stance"]
            .as_skill()
            .unwrap()
            .emp_policy,
        crate::behaviors::BehaviorEmpPolicy::Reset
    );
    assert_ne!(with_tpl.fingerprint, patched.fingerprint);

    let deleted = ModPack::load_with_overlays(sandbox_dir(), &[&add_tpl, &delete_tpl]).unwrap();
    assert!(
        !deleted.rules.behaviors.contains_key("custom_stance")
            && deleted.fingerprint == base.fingerprint
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&delete_used])
            .unwrap_err()
            .contains("unknown behavior template")
    );
}

#[test]
fn implicit_rules_and_compat_overlays_respect_rfc7396() {
    let tmp = tempfile::tempdir().unwrap();
    let implicit_rules = write_overlay(
        tmp.path(),
        "implicit_rules",
        &ref_overlay_manifest("implicit-rules"),
        &[("rules/entities/units/sniper.json", r#"{"max_life":2200}"#)],
    );
    let patched = ModPack::load_with_overlays(sandbox_dir(), &[&implicit_rules]).unwrap();
    assert_eq!(patched.rules.units["sniper"].max_life, 2200);

    let implicit_compat = write_overlay(
        tmp.path(),
        "implicit_compat",
        &ref_overlay_manifest("implicit-compat"),
        &[(
            "compat/aliases.json",
            r#"{"units":{"old_sniper":"sniper","obsolete_alias":null}}"#,
        )],
    );
    let base = ModPack::load(sandbox_dir()).unwrap();
    let compat_loaded = ModPack::load_with_overlays(sandbox_dir(), &[&implicit_compat]).unwrap();
    assert_eq!(compat_loaded.fingerprint, base.fingerprint);
    assert_eq!(
        compat_loaded
            .aliases
            .units
            .get("old_sniper")
            .map(String::as_str),
        Some("sniper")
    );
    assert!(!compat_loaded.aliases.units.contains_key("obsolete_alias"));
}

#[test]
fn standalone_rules_json_requires_explicit_schema_version() {
    let base = crate::testing::sandbox_pack();
    let mut rules_val = serde_json::to_value(base.rules.as_ref()).unwrap();
    let rules_json = serde_json::to_string(&rules_val).unwrap();
    assert_eq!(
        PackRules::from_json(&rules_json).unwrap().schema_version,
        PACK_RULES_SCHEMA_VERSION
    );
    assert_eq!(
        ModPack::from_json(None, &rules_json, None)
            .unwrap()
            .rules
            .schema_version,
        PACK_RULES_SCHEMA_VERSION
    );

    // Removing `schema_version` must fail closed when no manifest is present.
    rules_val.as_object_mut().unwrap().remove("schema_version");
    let without_version = serde_json::to_string(&rules_val).unwrap();
    assert!(
        PackRules::from_json(&without_version)
            .unwrap_err()
            .contains("missing field `schema_version`")
    );
    assert!(
        ModPack::from_json(None, &without_version, None)
            .unwrap_err()
            .contains("missing field `schema_version`")
    );

    // Wrong explicit version (legacy 1 or future 99) must be rejected.
    for bad_ver in [1_u32, 99] {
        let mut wrong = rules_val.clone();
        wrong["schema_version"] = Value::from(bad_ver);
        let text = serde_json::to_string(&wrong).unwrap();
        assert!(
            PackRules::from_json(&text)
                .unwrap_err()
                .contains("unsupported pack rules schema_version")
        );
    }
}

#[test]
fn manifest_derives_rules_schema_version_and_rejects_mismatch() {
    let tmp = tempfile::tempdir().unwrap();
    let base = crate::testing::sandbox_pack();
    let mut rules_val = serde_json::to_value(base.rules.as_ref()).unwrap();
    let with_matching = serde_json::to_string(&rules_val).unwrap();
    rules_val.as_object_mut().unwrap().remove("schema_version");
    let without_version = serde_json::to_string(&rules_val).unwrap();

    let manifest_inline = format!(
        r#"{{"schema_version":{PACK_SCHEMA_VERSION},"id":"inline-manifest","version":"1.0.0"}}"#
    );
    // In-memory with manifest: omitting `schema_version` in rules derives from manifest.
    let derived = ModPack::from_json(Some(&manifest_inline), &without_version, None).unwrap();
    assert_eq!(derived.rules.schema_version, PACK_SCHEMA_VERSION);
    let repeated = ModPack::from_json(Some(&manifest_inline), &with_matching, None).unwrap();
    assert_eq!(repeated.fingerprint, derived.fingerprint);

    // Base directory with `rules_file`: omitting or repeating matching version both succeed.
    let file_manifest = format!(
        r#"{{"schema_version":{PACK_SCHEMA_VERSION},"id":"single-file","version":"1.0.0","rules_file":"rules.json"}}"#
    );
    let dir_derived = write_overlay(
        tmp.path(),
        "base_derived",
        &file_manifest,
        &[("rules.json", &without_version)],
    );
    assert_eq!(
        ModPack::load(&dir_derived).unwrap().rules.schema_version,
        PACK_SCHEMA_VERSION
    );
    let dir_matching = write_overlay(
        tmp.path(),
        "base_matching",
        &file_manifest,
        &[("rules.json", &with_matching)],
    );
    assert_eq!(
        ModPack::load(&dir_matching).unwrap().fingerprint,
        derived.fingerprint
    );

    // Mismatched repeated `schema_version` (wrong integer, null, or wrong type) must fail closed.
    for (tag, bad) in [
        ("v1", Value::from(1)),
        ("v99", Value::from(99)),
        ("null", Value::Null),
        ("str", Value::from("2")),
    ] {
        let mut bad_rules = rules_val.clone();
        bad_rules["schema_version"] = bad;
        let bad_json = serde_json::to_string(&bad_rules).unwrap();
        assert!(
            ModPack::from_json(Some(&manifest_inline), &bad_json, None)
                .unwrap_err()
                .contains("does not match manifest `schema_version`"),
            "in-memory mismatch case {tag} should fail"
        );
        let dir_bad = write_overlay(
            tmp.path(),
            &format!("base_bad_{tag}"),
            &file_manifest,
            &[("rules.json", &bad_json)],
        );
        assert!(
            ModPack::load(&dir_bad)
                .unwrap_err()
                .contains("does not match manifest `schema_version`"),
            "rules_file mismatch case {tag} should fail"
        );
    }
}

#[test]
fn overlay_validates_manifest_first_and_protects_root_schema_version() {
    let tmp = tempfile::tempdir().unwrap();

    // Overlay manifest is validated before any overlay rules payload is parsed or merged.
    let bad_rules_ov = write_overlay(
        tmp.path(),
        "broken_rules_ov",
        &ref_overlay_manifest_with("broken-rules", r#""rules_file":"patch.json""#),
        &[("patch.json", "{not valid json")],
    );
    let legacy_manifest_ov = write_overlay(
        tmp.path(),
        "legacy_manifest_ov",
        r#"{"schema_version":1,"kind":"overlay","id":"legacy-ov","version":"1.0.0","extends":"reference","rules_file":"patch.json"}"#,
        &[("patch.json", "{also not json")],
    );
    let err = ModPack::load_with_overlays(sandbox_dir(), &[&bad_rules_ov, &legacy_manifest_ov])
        .unwrap_err();
    assert!(
        err.contains("unsupported pack schema_version 1"),
        "expected overlay manifest error before rules parsing, got: {err}"
    );

    // Valid overlay `rules_file` without `schema_version` merges cleanly.
    let valid_file_ov = write_overlay(
        tmp.path(),
        "valid_file_ov",
        &ref_overlay_manifest_with("valid-file-ov", r#""rules_file":"patch.json""#),
        &[("patch.json", r#"{"units":{"sniper":{"max_life":2400}}}"#)],
    );
    let loaded = ModPack::load_with_overlays(sandbox_dir(), &[&valid_file_ov]).unwrap();
    assert_eq!(loaded.rules.units["sniper"].max_life, 2400);
    assert_eq!(loaded.rules.schema_version, PACK_RULES_SCHEMA_VERSION);

    // Overlay patches attempting to delete or overwrite root `schema_version` must be rejected.
    let forbidden_cases = [
        ("delete", r#"{"schema_version":null}"#, "delete"),
        ("downgrade", r#"{"schema_version":1}"#, "overwrite"),
        ("upgrade", r#"{"schema_version":99}"#, "overwrite"),
        (
            "same",
            &format!(r#"{{"schema_version":{PACK_RULES_SCHEMA_VERSION}}}"#),
            "overwrite",
        ),
    ];
    for (tag, patch_json, expected_action) in forbidden_cases {
        let ov = write_overlay(
            tmp.path(),
            &format!("patch_ver_{tag}"),
            &ref_overlay_manifest_with(&format!("patch-ver-{tag}"), r#""rules_file":"patch.json""#),
            &[("patch.json", patch_json)],
        );
        let err = ModPack::load_with_overlays(sandbox_dir(), &[&ov]).unwrap_err();
        assert!(
            err.contains(expected_action) && err.contains("root `schema_version`"),
            "case {tag} expected {expected_action} error, got: {err}"
        );
    }
}
