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

#[cfg(test)]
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
                "rules/entities/units/sniper.yaml",
                "max_life: 2500\nmove_speed: 12\n",
            ),
            (
                "rules/entities/units/guardian.yaml",
                "price:\n  unlock_supply: null\n",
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
        r#""assets_manifest":"assets/manifest.yaml""#,
    ))
    .unwrap();
    assert_eq!(
        (asset_only.kind, asset_only.assets_manifest.as_deref()),
        (PackKind::Overlay, Some("assets/manifest.yaml"))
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
            .contains("<slug>.fsm")
    );

    let legacy_unit = write_overlay(
        tmp.path(),
        "legacy_unit",
        &ref_overlay_manifest_with("legacy-unit", r#""rules_dir":"rules""#),
        &[("rules/entities/units/sniper.yaml", "behaviors: []\n")],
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

const LEAP: &str = r"movement
param enter: seconds
param exit: seconds
param range: meters
initial grounded
exposed_actions {scale_leap: {op: scale_active_timer, allowed_on_event: leap_start}}
arrival {exit_range: range}

state grounded {
    on enter_moving -> leaping
}

state leaping {
    phase transitioning
    overlay lock_agent()
    overlay suspend_skills()
    enter start_timer(duration: enter)
    enter emit_event(event: leap_start)
    on timer_complete -> airborne
}

state airborne {
    phase active
    export_states [airborne]
    overlay rvo_channel(channel: {kind: isolated, channel: leap})
    overlay suppress_main_attack()
    on leave_moving -> landing
}

state landing {
    phase transitioning
    overlay lock_agent()
    overlay suspend_skills()
    enter start_timer(duration: exit)
    enter emit_event(event: land_start)
    on timer_complete -> grounded
}
";

#[test]
fn movement_behavior_template_overlays_replace_delete_and_bind_units() {
    let tmp = tempfile::tempdir().unwrap();
    let leap_tpl = LEAP;

    let add_move = write_overlay(
        tmp.path(),
        "add_move",
        &ref_overlay_manifest("add-move"),
        &[
            ("rules/behaviors/leap.fsm", leap_tpl),
            (
                "rules/entities/units/brawler.yaml",
                "locomotion:\n  template: leap\n  params:\n    enter: 0.5\n    exit: 1\n    range: 15\n",
            ),
        ],
    );
    let patch_move = write_overlay(
        tmp.path(),
        "patch_move",
        &ref_overlay_manifest("patch-move"),
        &[(
            "rules/behaviors/leap.fsm",
            &leap_tpl.replace(
                "overlay suppress_main_attack()",
                "overlay visibility(visibility: stealth) overlay suppress_main_attack()",
            ),
        )],
    );
    let delete_move = write_overlay(
        tmp.path(),
        "delete_move",
        &ref_overlay_manifest("delete-move"),
        &[("rules/behaviors/leap.fsm", "delete")],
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
fn typed_behavior_template_overlays_replace_delete_and_affect_fingerprint() {
    let tmp = tempfile::tempdir().unwrap();
    let add_tpl = write_overlay(
        tmp.path(),
        "add_tpl",
        &ref_overlay_manifest("add-tpl"),
        &[(
            "rules/behaviors/custom_stance.fsm",
            "skill param bonus: rate initial ready state ready {overlay stat_modifiers(damage_rate: bonus)}",
        )],
    );
    let patch_tpl = write_overlay(
        tmp.path(),
        "patch_tpl",
        &ref_overlay_manifest("patch-tpl"),
        &[(
            "rules/behaviors/custom_stance.fsm",
            "skill emp_policy reset initial fresh state fresh {}",
        )],
    );
    let delete_tpl = write_overlay(
        tmp.path(),
        "delete_tpl",
        &ref_overlay_manifest("delete-tpl"),
        &[("rules/behaviors/custom_stance.fsm", "delete")],
    );
    let delete_used = write_overlay(
        tmp.path(),
        "delete_used",
        &ref_overlay_manifest("delete-used"),
        &[("rules/behaviors/dynamic_rvo_spacing.fsm", "delete")],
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
    assert!(
        patched.rules.behaviors["custom_stance"]
            .as_skill()
            .unwrap()
            .params
            .is_empty()
    );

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
        &[("rules/entities/units/sniper.yaml", "max_life: 2200\n")],
    );
    let patched = ModPack::load_with_overlays(sandbox_dir(), &[&implicit_rules]).unwrap();
    assert_eq!(patched.rules.units["sniper"].max_life, 2200);

    let implicit_compat = write_overlay(
        tmp.path(),
        "implicit_compat",
        &ref_overlay_manifest("implicit-compat"),
        &[(
            "compat/aliases.yaml",
            "units:\n  old_sniper: sniper\n  obsolete_alias: null\n",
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

#[test]
fn root_mode_and_entity_overlays_are_merged_by_slug() {
    let tmp = tempfile::tempdir().unwrap();
    let custom_econ = "def configure(mode):\n    mode.economy.set_technology_repeat_step(200)\n    mode.economy.set_reinforce_decline(71)\n    mode.economy.set_round_supply(first = 200, increase = 200, max = 4000)\n";
    let mode = write_overlay(
        tmp.path(),
        "mode",
        &ref_overlay_manifest("mode"),
        &[("modes/standard_1v1/economy.star", custom_econ)],
    );
    let entity = write_overlay(
        tmp.path(),
        "entity",
        &ref_overlay_manifest("entity"),
        &[("rules/entities/perks/test_card.yaml", "supply: 23\n")],
    );
    let pack = ModPack::load_with_overlays(sandbox_dir(), &[mode, entity]).unwrap();
    assert_eq!(
        pack.rules.modes["standard_1v1"].scripts["economy.star"],
        custom_econ
    );
    assert_eq!(pack.rules.perks["test_card"].supply, Some(23));
}

#[test]
fn mode_sources_merge_by_filename_support_script_delete_and_affect_fingerprint() {
    let base = ModPack::load(sandbox_dir()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let pool_source = "def configure_catalog(catalog):\n    catalog.exclude('range_optic')\n";
    let overlay = write_overlay(
        tmp.path(),
        "policy",
        &ref_overlay_manifest("policy"),
        &[("modes/standard_1v1/pool.star", pool_source)],
    );
    let patched = ModPack::load_with_overlays(sandbox_dir(), &[&overlay]).unwrap();
    assert_ne!(base.fingerprint, patched.fingerprint);
    let mode = &patched.rules.modes["standard_1v1"];
    assert_eq!(mode.scripts["pool.star"], pool_source);
    assert_eq!(
        mode.scripts["mode.star"],
        base.rules.modes["standard_1v1"].scripts["mode.star"]
    );
    assert_eq!(
        mode.scripts["economy.star"],
        base.rules.modes["standard_1v1"].scripts["economy.star"]
    );

    // An overlay can delete an auxiliary script with `delete` while replacing `mode.star`.
    let drop_pool = write_overlay(
        tmp.path(),
        "drop_pool",
        &ref_overlay_manifest("drop-pool"),
        &[
            ("modes/standard_1v1/pool.star", "delete\n"),
            (
                "modes/standard_1v1/mode.star",
                "def initialize(mode):\n    pass\n",
            ),
        ],
    );
    let dropped = ModPack::load_with_overlays(sandbox_dir(), &[&drop_pool]).unwrap();
    assert!(
        !dropped.rules.modes["standard_1v1"]
            .scripts
            .contains_key("pool.star")
    );
    assert!(
        dropped.rules.modes["standard_1v1"]
            .scripts
            .contains_key("mode.star")
    );

    // Deleting `mode.star` itself fails closed at validation.
    let drop_entry = write_overlay(
        tmp.path(),
        "drop_entry",
        &ref_overlay_manifest("drop-entry"),
        &[("modes/standard_1v1/mode.star", "delete\n")],
    );
    let err = ModPack::load_with_overlays(sandbox_dir(), &[&drop_entry]).unwrap_err();
    assert!(err.contains("missing mode.star"), "{err}");
}

#[test]
fn rejects_retired_paths_and_yaml_mode_files() {
    for (path, body, token) in [
        ("rules/tactics/powers.json", "{}", "obsolete"),
        ("rules/tactics/powers.yaml", "{}", "obsolete"),
        (
            "rules/entities/specialists/legacy_spec.yaml",
            "supply: 0\n",
            "obsolete entities/specialists/",
        ),
        (
            "modes/standard_1v1/mode.star",
            "  ",
            "invalid or empty script",
        ),
        (
            "modes/standard_1v1/bad-name.star",
            "x = 0",
            "unexpected mode file",
        ),
        ("rules/modes/duel/mode.yaml", "{}", "pack root"),
        (
            "modes/standard_1v1/mode.yaml",
            "driver: unknown\n",
            "obsolete YAML mode file",
        ),
        (
            "modes/standard_1v1/economy.yaml",
            "reinforce_decline: 50\n",
            "obsolete YAML mode file",
        ),
        (
            "modes/standard_1v1/opening.yaml",
            "default_scenario: arena_default\n",
            "obsolete YAML mode file",
        ),
        (
            "modes/standard_1v1/reinforcements.yaml",
            "ordinary_count: 4\n",
            "obsolete YAML mode file",
        ),
        (
            "modes/standard_1v1.yaml",
            "null\n",
            "obsolete YAML mode tombstone",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let overlay = write_overlay(
            tmp.path(),
            "bad",
            &ref_overlay_manifest("bad"),
            &[(path, body)],
        );
        let err = ModPack::load_with_overlays(sandbox_dir(), &[overlay]).unwrap_err();
        assert!(err.contains(token), "case {path}: got {err}");
    }
}

#[test]
fn rejects_invalid_entity_and_mode_filename_slugs_and_stray_mode_files() {
    let cases = [
        (
            "rules/entities/equipments/Bad-Slug.yaml",
            "null",
            "invalid entity filename slug",
        ),
        (
            "rules/entities/tactics/123bad.yaml",
            "{}",
            "invalid entity filename slug",
        ),
        (
            "rules/entities/tactics/true.yaml",
            "{}",
            "invalid entity filename slug",
        ),
        (
            "rules/entities/tactics/sniper.json",
            "{}",
            "lowercase `.yaml` suffix",
        ),
        ("rules/world.json", "{}", "obsolete"),
        ("compat/aliases.json", "{}", "obsolete"),
        (
            "modes/Bad-Mode/mode.star",
            "def initialize(mode):\n    pass\n",
            "invalid mode directory slug",
        ),
        (
            "modes/extra_file.star",
            "x = 1\n",
            "unexpected file under modes/",
        ),
        (
            "modes/standard_1v1/extra.yaml",
            "{}",
            "unexpected mode file",
        ),
        (
            "modes/standard_1v1/economy.json",
            "{}",
            "unexpected mode file",
        ),
    ];
    for (path, body, token) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let overlay = write_overlay(
            tmp.path(),
            "bad_slug",
            &ref_overlay_manifest("bad-slug"),
            &[(path, body)],
        );
        let err = ModPack::load_with_overlays(sandbox_dir(), &[&overlay]).unwrap_err();
        assert!(err.contains(token), "case {path}: got {err}");
    }

    // Conflict: both modes/<slug>.star (`delete`) and modes/<slug>/ directory in same overlay.
    let tmp = tempfile::tempdir().unwrap();
    let conflict = write_overlay(
        tmp.path(),
        "conflict",
        &ref_overlay_manifest("conflict"),
        &[
            ("modes/standard_1v1.star", "delete\n"),
            (
                "modes/standard_1v1/mode.star",
                "def initialize(mode):\n    pass\n",
            ),
        ],
    );
    let err = ModPack::load_with_overlays(sandbox_dir(), &[&conflict]).unwrap_err();
    assert!(
        err.contains("both a directory and a delete tombstone"),
        "{err}"
    );
}

#[test]
fn overlay_deleting_referenced_entities_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let del_tower = write_overlay(
        tmp.path(),
        "del_tower",
        &ref_overlay_manifest("del-tower"),
        &[("rules/entities/structures/energy_tower.yaml", "null")],
    );
    let err = ModPack::load_with_overlays(sandbox_dir(), &[&del_tower]).unwrap_err();
    assert!(err.contains("energy_tower"), "got {err}");

    // Deleting an unreferenced tactic succeeds cleanly and changes fingerprint.
    let del_tactic = write_overlay(
        tmp.path(),
        "del_tactic",
        &ref_overlay_manifest("del-tactic"),
        &[("rules/entities/tactics/orbital_strike.yaml", "null")],
    );
    let base = ModPack::load(sandbox_dir()).unwrap();
    let patched = ModPack::load_with_overlays(sandbox_dir(), &[&del_tactic]).unwrap();
    assert!(!patched.rules.tactics.contains_key("orbital_strike"));
    assert_ne!(patched.fingerprint, base.fingerprint);
}

#[test]
fn multiple_modes_never_implicitly_select_a_primary_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let base = ModPack::load(sandbox_dir()).unwrap();
    let extra_mode = &base.rules.modes["standard_1v1"];
    let extra_files: Vec<(String, String)> = extra_mode
        .scripts
        .iter()
        .map(|(name, src)| (format!("modes/blitz_1v1/{name}"), src.clone()))
        .collect();
    let extra_refs: Vec<(&str, &str)> = extra_files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let add_mode = write_overlay(
        tmp.path(),
        "add_mode",
        &ref_overlay_manifest("add-mode"),
        &extra_refs,
    );
    let multi = ModPack::load_with_overlays(sandbox_dir(), &[&add_mode]).unwrap();
    assert_eq!(multi.rules.modes.len(), 2);
    assert!(multi.rules.primary_mode().is_none());
    let err = multi.rules.single_mode().unwrap_err();
    assert!(err.contains("multiple modes"), "{err}");
    // Static IDs and CompiledRules succeed across 2 valid modes sharing a physical map.
    let compiled_a = multi.compiled_rules();
    let compiled_b = crate::CompiledRules::from_pack(&multi);
    assert!(std::sync::Arc::ptr_eq(&compiled_a, &compiled_b));
    assert!(std::sync::Arc::ptr_eq(
        &compiled_a.behaviors,
        &compiled_b.behaviors
    ));
    let inv = crate::ModeSlugInventory {
        starters: ["vanguard_squad".to_owned()].into_iter().collect(),
        scenarios: ["arena_default".to_owned()].into_iter().collect(),
        structure_groups: ["group_71".to_owned()].into_iter().collect(),
        unit_round_pools: ["pool_1".to_owned()].into_iter().collect(),
        unit_cards: ["trooper_1x_lv1@2".to_owned()].into_iter().collect(),
    };
    assert!(compiled_a.resolve_mode_ids(&inv).is_ok());

    // Removing the extra mode via a modes/<slug>.star `delete` tombstone restores single mode.
    let del_mode = write_overlay(
        tmp.path(),
        "del_mode",
        &ref_overlay_manifest("del-mode"),
        &[("modes/blitz_1v1.star", "delete\n")],
    );
    let restored = ModPack::load_with_overlays(sandbox_dir(), &[&add_mode, &del_mode]).unwrap();
    assert_eq!(restored.rules.modes.len(), 1);
    assert_eq!(restored.fingerprint, base.fingerprint);
    assert!(restored.rules.single_mode().unwrap().is_some());

    // Removing all modes yields a valid mode-less pack whose CompiledRules still compile.
    let del_standard = write_overlay(
        tmp.path(),
        "del_standard",
        &ref_overlay_manifest("del-standard"),
        &[("modes/standard_1v1.star", "delete\n")],
    );
    let modeless = ModPack::load_with_overlays(sandbox_dir(), &[&del_standard]).unwrap();
    assert!(modeless.rules.modes.is_empty());
    assert!(modeless.rules.single_mode().unwrap().is_none());
    assert!(
        modeless
            .compiled_rules()
            .map(base.compiled_rules().default_physical_map())
            .is_some()
    );
}

#[test]
fn bad_behavior_template_still_fails_closed_at_load_and_compile() {
    let tmp = tempfile::tempdir().unwrap();
    let bad_ov = write_overlay(
        tmp.path(),
        "bad_template",
        &ref_overlay_manifest("bad-template"),
        &[(
            "rules/behaviors/tactics/orbital_strike.yaml",
            "behavior: unknown_template_kind\n",
        )],
    );
    let err = ModPack::load_with_overlays(sandbox_dir(), &[&bad_ov]).unwrap_err();
    assert!(
        err.contains("unknown") || err.contains("behavior"),
        "unexpected error: {err}"
    );
}

#[test]
fn standalone_json_dir_zip_and_pure_modes_overlay_are_equivalent() {
    let tmp = tempfile::tempdir().unwrap();
    let dir_base = ModPack::load(sandbox_dir()).unwrap();
    let rules_json = serde_json::to_string(dir_base.rules.as_ref()).unwrap();
    let json_base = ModPack::from_json(None, &rules_json, None).unwrap();
    assert_eq!(dir_base.rules, json_base.rules);
    assert_eq!(dir_base.fingerprint, json_base.fingerprint);

    let base_zip = tmp.path().join("base.zip");
    crate::testing::write_test_zip(&base_zip, &[("", sandbox_dir())]);
    let zip_base = ModPack::load(&base_zip).unwrap();
    assert_eq!(zip_base.rules, dir_base.rules);
    assert_eq!(zip_base.fingerprint, dir_base.fingerprint);

    let base_bytes = crate::ZipSource::from(fs::read(&base_zip).unwrap());
    let mem_base = ModPack::load_zip_bytes(&base_bytes, &[]).unwrap();
    assert_eq!(mem_base.rules, dir_base.rules);
    assert_eq!(mem_base.fingerprint, dir_base.fingerprint);

    // Pure modes/ overlay (no rules/ directory): directory vs .zip vs in-memory .zip vs rules_file.
    let patched_econ = "def configure(mode):\n    mode.economy.set_technology_repeat_step(200)\n    mode.economy.set_reinforce_decline(85)\n    mode.economy.set_round_supply(first = 200, increase = 200, max = 4000)\n";
    let mode_ov_dir = write_overlay(
        tmp.path(),
        "pure_mode_ov",
        &ref_overlay_manifest("pure-mode-ov"),
        &[("modes/standard_1v1/economy.star", patched_econ)],
    );
    let insp = crate::pack_archive::inspect_pack(&mode_ov_dir).unwrap();
    assert!(insp.has_data);

    let mode_ov_zip = tmp.path().join("pure_mode_ov.zip");
    crate::testing::write_test_zip(&mode_ov_zip, &[("", &mode_ov_dir)]);
    let patch_json = serde_json::json!({
        "modes": {
            "standard_1v1": {
                "scripts": {
                    "economy.star": patched_econ
                }
            }
        }
    })
    .to_string();
    let file_ov_dir = write_overlay(
        tmp.path(),
        "file_mode_ov",
        &ref_overlay_manifest_with("file-mode-ov", r#""rules_file":"patch.json""#),
        &[("patch.json", &patch_json)],
    );

    let from_dir_ov = ModPack::load_with_overlays(sandbox_dir(), &[&mode_ov_dir]).unwrap();
    let from_zip_ov = ModPack::load_with_overlays(&base_zip, &[&mode_ov_zip]).unwrap();
    let ov_bytes = fs::read(&mode_ov_zip).unwrap();
    let from_mem_ov = ModPack::load_zip_bytes(&base_bytes, &[ov_bytes.into()]).unwrap();
    let from_file_ov = ModPack::load_with_overlays(sandbox_dir(), &[&file_ov_dir]).unwrap();

    for variant in [&from_zip_ov, &from_mem_ov, &from_file_ov] {
        assert_eq!(variant.rules, from_dir_ov.rules);
        assert_eq!(variant.fingerprint, from_dir_ov.fingerprint);
    }
    assert_eq!(
        from_dir_ov.rules.modes["standard_1v1"].scripts["economy.star"],
        patched_econ
    );
}

#[test]
fn zip_overlays_reject_obsolete_or_case_mismatched_files() {
    let tmp = tempfile::tempdir().unwrap();
    let base_zip = tmp.path().join("base.zip");
    crate::testing::write_test_zip(&base_zip, &[("", sandbox_dir())]);
    let base_bytes = crate::ZipSource::from(fs::read(base_zip).unwrap());
    // Archives with uppercase `.YAML` or legacy `.json`/`.yaml` entity/mode filenames must fail closed
    // rather than silently colliding or being ignored.
    for (entry_path, body, token) in [
        (
            "rules/entities/tactics/orbital_strike.YAML",
            "null",
            "lowercase `.yaml` suffix",
        ),
        (
            "rules/entities/tactics/orbital_strike.json",
            "null",
            "lowercase `.yaml` suffix",
        ),
        (
            "modes/standard_1v1/economy.YAML",
            "reinforce_decline: 85\n",
            "unexpected mode file",
        ),
        (
            "modes/standard_1v1/economy.json",
            r#"{"reinforce_decline":85}"#,
            "unexpected mode file",
        ),
        (
            "modes/standard_1v1/economy.yaml",
            "reinforce_decline: 85\n",
            "obsolete YAML mode file",
        ),
    ] {
        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("pack.yaml", opts).unwrap();
            std::io::Write::write_all(&mut zip, ref_overlay_manifest("bad-case").as_bytes())
                .unwrap();
            zip.start_file(entry_path, opts).unwrap();
            std::io::Write::write_all(&mut zip, body.as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        let err = ModPack::load_zip_bytes(&base_bytes, &[buf.into()]).unwrap_err();
        assert!(err.contains(token), "case {entry_path}: got {err}");
    }
}

#[test]
fn source_templates_preserve_fingerprint_across_formatting_and_json_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let load = |source: &str| {
        let dir = write_overlay(
            tmp.path(),
            "source",
            &ref_overlay_manifest("source"),
            &[("rules/behaviors/pulse.fsm", source)],
        );
        ModPack::load_with_overlays(sandbox_dir(), &[dir]).unwrap()
    };
    let source = "skill param delay: seconds = 1s timer t initial idle
        rule reset { on death -> idle { t = 0s } }
        state idle {
            on pre_step if t.next >= delay -> active
            on pre_step -> idle {advance t}
            use reset
        }
        state active {use reset}";
    let pack = load(source);
    assert_eq!(
        pack.fingerprint,
        load(&format!("# source\n{source} // EOF")).fingerprint
    );
    let tree = serde_json::to_string(&*pack.rules).unwrap();
    let restored = ModPack::from_json(None, &tree, None).unwrap();
    assert_eq!(restored.fingerprint, pack.fingerprint);
    assert_eq!(restored.rules, pack.rules);
    assert_ne!(
        load(&source.replace("1s", "2s")).fingerprint,
        pack.fingerprint
    );
}

#[test]
fn directory_rejects_inline_machines_and_reports_bad_source_locations() {
    let tmp = tempfile::tempdir().unwrap();
    for (file, text, error) in [
        (
            "rules/entities/equipments/core.yaml",
            "effects:\n  - type: behavior\n    initial: idle\n    states:\n      idle: {}\n",
            "inline behavior",
        ),
        (
            "rules/behaviors/broken.fsm",
            "skill initial idle\nstate idle { use missing }",
            "line 2",
        ),
    ] {
        let dir = write_overlay(
            tmp.path(),
            error,
            &ref_overlay_manifest("source"),
            &[(file, text)],
        );
        let err = ModPack::load_with_overlays(sandbox_dir(), &[dir]).unwrap_err();
        assert!(err.contains(file) && err.contains(error), "{err}");
    }

    // Conflicting `pack.json` next to `pack.yaml` or legacy `pack.json`-only fails closed.
    let conflict = write_overlay(
        tmp.path(),
        "conflict_manifest",
        &ref_overlay_manifest("conflict"),
        &[
            ("pack.json", "{}"),
            ("rules/entities/units/sniper.yaml", "max_life: 2100\n"),
        ],
    );
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&conflict])
            .unwrap_err()
            .contains("conflicting `pack.yaml` and obsolete `pack.json`")
    );

    let legacy_only = tmp.path().join("legacy_only_manifest");
    fs::create_dir_all(&legacy_only).unwrap();
    fs::write(legacy_only.join("pack.json"), ref_overlay_manifest("old")).unwrap();
    assert!(
        ModPack::load_with_overlays(sandbox_dir(), &[&legacy_only])
            .unwrap_err()
            .contains("obsolete `pack.json`")
    );

    // YAML comments, layout, and array wholesale replacement in overlays.
    let compact = write_overlay(
        tmp.path(),
        "yaml_compact",
        &ref_overlay_manifest("yaml-fmt"),
        &[(
            "rules/entities/units/sniper.yaml",
            "max_life: 2300\nexperience:\n  loot_exp: [10, 20, 30]\n",
        )],
    );
    let verbose = write_overlay(
        tmp.path(),
        "yaml_verbose",
        &format!(
            "# overlay manifest comment\n{}\n",
            ref_overlay_manifest("yaml-fmt")
        ),
        &[(
            "rules/entities/units/sniper.yaml",
            "# balance tweak\nmax_life: 2300 # inline comment\nexperience:\n  loot_exp:\n    - 10\n    - 20\n    - 30\n",
        )],
    );
    let p_compact = ModPack::load_with_overlays(sandbox_dir(), &[&compact]).unwrap();
    let p_verbose = ModPack::load_with_overlays(sandbox_dir(), &[&verbose]).unwrap();
    assert_eq!(p_compact.fingerprint, p_verbose.fingerprint);
    assert_eq!(p_compact.rules, p_verbose.rules);
    assert_eq!(
        p_compact.rules.units["sniper"].experience.loot_exp,
        vec![10, 20, 30]
    );
}
