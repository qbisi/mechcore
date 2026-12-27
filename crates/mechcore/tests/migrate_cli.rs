#![cfg(feature = "mechabellum-tests")]

use mechcore_document::CompiledCatalog;
use std::{fs, process::Command};

fn mechabellum_build() -> &'static str {
    CompiledCatalog::test_mechabellum().build.as_str()
}

const OLD_BUILD: &str = "0.0.0.0.1";

fn mechcore() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env(
        "MECHCORE_PROFILE",
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
    );
    cmd
}

fn sample_old_layout_yaml() -> String {
    format!(
        "\
# preserved layout comment
kind: layout
game_build: {OLD_BUILD}
seed: 7
round: 2
blue:
  officers: [secondary_equipment_expert]
  units:
  - {{name: fang, index: 0, position: {{x: 5, y: -120}}, exp: 100/9999, equipments: [small_amplifying_core]}}
  battle_skills:
  - {{name: orbital_bombardment, positions: [{{x: 0, y: 120}}]}}
red:
  officers: [mass_production_heavy_armor]
  units:
  - {{name: marksman, index: 0, position: {{x: 0, y: -120}}, equipments: [secondary_heavy_armor]}}
"
    )
}

#[test]
fn format_and_verify_old_layout_hint_migrate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old_layout.yaml");
    fs::write(&path, sample_old_layout_yaml()).unwrap();

    // Strict verify refuses old build and points to `mechcore migrate`.
    let verify_old = mechcore().args(["verify"]).arg(&path).output().unwrap();
    assert!(!verify_old.status.success());
    let verify_stdout = String::from_utf8_lossy(&verify_old.stdout);
    assert!(
        verify_stdout.contains("mechcore migrate"),
        "{verify_stdout}"
    );

    // `format` on old build performs pure syntactic formatting and keeps build + old names.
    let fmt_old = mechcore().args(["format"]).arg(&path).output().unwrap();
    assert!(
        fmt_old.status.success(),
        "{}",
        String::from_utf8_lossy(&fmt_old.stderr)
    );
    let fmt_text = String::from_utf8(fmt_old.stdout).unwrap();
    assert!(fmt_text.starts_with("# preserved layout comment\n"));
    assert!(fmt_text.contains(OLD_BUILD));
    assert!(fmt_text.contains("small_amplifying_core"));

    // `format --expanded` on old build is refused with `mechcore migrate` hint.
    let fmt_exp = mechcore()
        .args(["format", "--expanded"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(fmt_exp.status.code(), Some(3));
    let fmt_exp_err = String::from_utf8_lossy(&fmt_exp.stderr);
    assert!(fmt_exp_err.contains("mechcore migrate"), "{fmt_exp_err}");
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn migrate_and_convert_old_layout_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old_layout.yaml");
    let report_path = dir.path().join("layout_report.json");
    fs::write(&path, sample_old_layout_yaml()).unwrap();

    // `migrate --round 1` on a layout is a usage error (exit 2).
    let bad_round = mechcore()
        .args(["migrate", "--round", "1"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(bad_round.status.code(), Some(2));

    // `convert --to fight` transparently migrates old layout.
    let converted = mechcore()
        .args(["convert"])
        .arg(&path)
        .args(["--to", "fight"])
        .output()
        .unwrap();
    assert!(
        converted.status.success(),
        "{}",
        String::from_utf8_lossy(&converted.stderr)
    );
    let fight_yaml = String::from_utf8(converted.stdout).unwrap();
    assert!(fight_yaml.contains("basic_amplifying_core"));

    // `migrate --expanded --write --report` migrates in place, emits structured report, and passes strict verify.
    let migrated = mechcore()
        .args(["migrate", "--expanded", "--write", "--report"])
        .arg(&report_path)
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        migrated.status.success(),
        "{}",
        String::from_utf8_lossy(&migrated.stderr)
    );
    assert_eq!(migrated.stdout, b"");
    let written = fs::read_to_string(&path).unwrap();
    assert!(written.starts_with("# preserved layout comment\n"));
    assert!(!written.contains(OLD_BUILD));
    assert!(written.contains("basic_amplifying_core"));
    assert!(written.contains("basic_equipment_specialist"));
    assert!(written.contains("mass_produced_heavy_armor"));
    assert!(written.contains("basic_heavy_armor"));
    assert!(written.contains("sub_effects:"));

    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(report["schema"], "mechcore.migrate-report");
    assert_eq!(report["source_build"], OLD_BUILD);
    assert_eq!(report["target_build"], mechabellum_build());
    assert!(report.get("round").is_none());
    assert_eq!(report["supply_top_up"]["blue"], 0);
    assert_eq!(report["supply_top_up"]["red"], 0);
    let aliases = report["aliases_applied"].as_array().unwrap();
    assert!(aliases.iter().any(|entry| {
        entry["namespace"] == "equipments"
            && entry["from"] == "small_amplifying_core"
            && entry["to"] == "basic_amplifying_core"
    }));
    assert!(aliases.iter().any(|entry| {
        entry["namespace"] == "officers"
            && entry["from"] == "secondary_equipment_expert"
            && entry["to"] == "basic_equipment_specialist"
    }));

    let verify_new = mechcore().args(["verify"]).arg(&path).output().unwrap();
    assert!(
        verify_new.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_new.stderr)
    );
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn migrate_refuses_fight_without_modifying_file_and_convert_resimulates_it() {
    let dir = tempfile::tempdir().unwrap();
    let fight_path = dir.path().join("old_fight.yaml");
    let report_path = dir.path().join("should_not_exist.json");
    let raw = format!(
        "\
# fight header comment
kind: fight
source: game
game_build: {OLD_BUILD}
seed: 7
round: 1
blue:
  officers: [secondary_equipment_expert]
  units:
  - {{name: fang, index: 0, position: {{x: 5, y: -120}}, equipments: [small_amplifying_core]}}
red:
  units:
  - {{name: marksman, index: 0, position: {{x: 0, y: -120}}}}
outcome:
  blue: {{core_damage: 9999}}
  red: {{core_damage: 9999}}
asserts:
- sql: select count(distinct formation_id) from formations
  rows:
  - [2]
ticks: 1
hash: 25:0000000000000000000000000000000000000000000000000000000000000000
"
    );
    fs::write(&fight_path, &raw).unwrap();

    // Syntactic format preserves old build & aliases and formats SQL.
    let fmt = mechcore()
        .args(["format"])
        .arg(&fight_path)
        .output()
        .unwrap();
    assert!(
        fmt.status.success(),
        "{}",
        String::from_utf8_lossy(&fmt.stderr)
    );
    let fmt_text = String::from_utf8(fmt.stdout).unwrap();
    assert!(fmt_text.contains(OLD_BUILD));
    assert!(fmt_text.contains("small_amplifying_core"));
    assert!(fmt_text.contains("SELECT"));

    // `migrate` refuses `kind: fight` (exit 3), never touches the file or report,
    // and points users to `mechcore convert <fight.yaml> --to fight`.
    let refused = mechcore()
        .args(["migrate", "--write", "--report"])
        .arg(&report_path)
        .arg(&fight_path)
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(3));
    assert_eq!(refused.stdout, b"");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("convert"), "{stderr}");
    assert!(stderr.contains("--to fight"), "{stderr}");
    assert_eq!(fs::read_to_string(&fight_path).unwrap(), raw);
    assert!(!report_path.exists());

    // `convert <old-fight.yaml> --to fight` projects the starting layout with aliases
    // and re-simulates cleanly under `source: simulator`.
    let converted = mechcore()
        .args(["convert"])
        .arg(&fight_path)
        .args(["--to", "fight"])
        .output()
        .unwrap();
    assert!(
        converted.status.success(),
        "{}",
        String::from_utf8_lossy(&converted.stderr)
    );
    let resimulated_yaml = String::from_utf8(converted.stdout).unwrap();
    assert!(resimulated_yaml.contains("source: simulator"));
    assert!(!resimulated_yaml.contains(OLD_BUILD));
    assert!(resimulated_yaml.contains("basic_amplifying_core"));
    assert!(resimulated_yaml.contains("basic_equipment_specialist"));
    assert!(!resimulated_yaml.contains("core_damage: 9999"));

    let resimulated_path = dir.path().join("resimulated_fight.yaml");
    fs::write(&resimulated_path, &resimulated_yaml).unwrap();
    let verify = mechcore()
        .args(["verify"])
        .arg(&resimulated_path)
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );
}

fn sample_old_match_yaml() -> String {
    format!(
        "\
# match header comment
kind: match
build: {OLD_BUILD}
source: game
reinforce: true
max_round: 10
map_id: 1021
seed: 12345
blue:
  name: BluePlayer
  tech_loadout:
    fang: [range_enhancement, removed_old_tech]
    marksman: [range_enhancement]
red:
  name: RedPlayer
  tech_loadout: full
---
kind: state
round: 1
random_state: [1, 2, 3, 4]
reinforce_pool: {{removed: [secondary_equipment_expert], added: [mass_production_heavy_armor]}}
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 2000
  supply: 50
  unlocked_units: [fang, marksman]
  tower_strengthen_levels: [0, 0]
  equipments: [small_amplifying_core]
  next_index: {{unit: 1, contraption: 0}}
  officers: [secondary_equipment_expert]
  units:
  - {{name: fang, index: 0, value: 100, position: {{x: 5, y: -120}}}}
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 2000
  supply: 400
  unlocked_units: [fang, marksman]
  tower_strengthen_levels: [0, 0]
  next_index: {{unit: 1, contraption: 0}}
  officers: []
  units:
  - {{name: marksman, index: 0, value: 100, position: {{x: 0, y: -120}}}}
---
kind: action
round: 1
blue:
- {{type: buy_unit, name: fang, position: {{x: -65, y: -120}}}}
- {{type: use_equipment, name: small_amplifying_core, index: 0}}
red: []
---
kind: state
round: 2
random_state: [1, 2, 3, 4]
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 0
  supply: 400
  unlocked_units: [fang]
  tower_strengthen_levels: [0, 0]
  next_index: {{unit: 1, contraption: 0}}
  officers: []
  units:
  - {{name: fang, index: 0, value: 100, position: {{x: 5, y: -120}}}}
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 1500
  supply: 400
  unlocked_units: [marksman]
  tower_strengthen_levels: [0, 0]
  next_index: {{unit: 1, contraption: 0}}
  officers: []
  units:
  - {{name: marksman, index: 0, value: 100, position: {{x: 0, y: -120}}}}
---
kind: result
round: 1
winner: red
blue: {{reactor_core: 0}}
red: {{reactor_core: 1500}}
"
    )
}

#[test]
fn migrate_old_match_preserves_source_tops_up_supply_and_writes_report() {
    let dir = tempfile::tempdir().unwrap();
    let match_path = dir.path().join("old_match.yaml");
    let report_path = dir.path().join("match_report.json");
    fs::write(&match_path, sample_old_match_yaml()).unwrap();

    // Strict verify refuses old match.
    let verify_old = mechcore()
        .args(["verify"])
        .arg(&match_path)
        .output()
        .unwrap();
    assert!(!verify_old.status.success());

    // Syntactic format preserves old build and all segments.
    let fmt = mechcore()
        .args(["format"])
        .arg(&match_path)
        .output()
        .unwrap();
    assert!(
        fmt.status.success(),
        "{}",
        String::from_utf8_lossy(&fmt.stderr)
    );
    let fmt_text = String::from_utf8(fmt.stdout).unwrap();
    assert!(fmt_text.contains(OLD_BUILD));
    assert!(fmt_text.contains("kind: result"));

    // Migrate (default last non-terminal round = round 1) truncates, preserves `source: game`,
    // applies aliases, tops up supply (50 -> 100), and writes structured JSON report.
    let migrated = mechcore()
        .args(["migrate", "--report"])
        .arg(&report_path)
        .arg(&match_path)
        .output()
        .unwrap();
    assert!(
        migrated.status.success(),
        "{}",
        String::from_utf8_lossy(&migrated.stderr)
    );
    assert_eq!(migrated.stderr, b"");
    let mig_text = String::from_utf8(migrated.stdout).unwrap();
    assert!(mig_text.starts_with("# match header comment\n"));
    assert!(mig_text.contains(&format!("build: {}", mechabellum_build())));
    assert!(mig_text.contains("source: game"));
    assert!(!mig_text.contains("kind: result"));
    assert!(mig_text.contains("basic_amplifying_core"));
    assert!(mig_text.contains("basic_equipment_specialist"));
    assert!(mig_text.contains("supply: 100"));

    // Verify MigrationReport written by `--report`.
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(report["schema"], "mechcore.migrate-report");
    assert_eq!(report["source_build"], OLD_BUILD);
    assert_eq!(report["target_build"], mechabellum_build());
    assert_eq!(report["round"], 1);
    assert_eq!(report["supply_top_up"]["blue"], 50);
    assert_eq!(report["supply_top_up"]["red"], 0);
    assert_eq!(
        report["dropped_techs"],
        serde_json::json!([{
            "side": "blue",
            "unit": "fang",
            "tech": "removed_old_tech"
        }])
    );

    // Migrated truncated match is valid under current-build `format`.
    let mig_path = dir.path().join("migrated_match.yaml");
    fs::write(&mig_path, &mig_text).unwrap();
    let reformat = mechcore().args(["format"]).arg(&mig_path).output().unwrap();
    assert!(
        reformat.status.success(),
        "{}",
        String::from_utf8_lossy(&reformat.stderr)
    );

    // Terminal round 2 is refused by `migrate --round 2`.
    let bad_round = mechcore()
        .args(["migrate", "--round", "2"])
        .arg(&match_path)
        .output()
        .unwrap();
    assert_eq!(bad_round.status.code(), Some(3));
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn convert_old_match_projects_and_simulates_while_refusing_grbr() {
    let dir = tempfile::tempdir().unwrap();
    let match_path = dir.path().join("old_match.yaml");
    fs::write(&match_path, sample_old_match_yaml()).unwrap();

    // `convert --to layout` succeeds on old match with supply top-up.
    let layout_out = mechcore()
        .args(["convert"])
        .arg(&match_path)
        .args(["--to", "layout"])
        .output()
        .unwrap();
    assert!(
        layout_out.status.success(),
        "{}",
        String::from_utf8_lossy(&layout_out.stderr)
    );
    let layout_yaml = String::from_utf8(layout_out.stdout).unwrap();
    assert!(layout_yaml.contains("basic_amplifying_core"));

    // `convert --to fight` exercises simulating a migrated old-build match round cleanly.
    let fight_path = dir.path().join("migrated_fight.yaml");
    let fight_out = mechcore()
        .args(["convert"])
        .arg(&match_path)
        .args(["--to", "fight"])
        .arg(&fight_path)
        .output()
        .unwrap();
    assert!(
        fight_out.status.success(),
        "{}",
        String::from_utf8_lossy(&fight_out.stderr)
    );
    assert!(fight_path.exists());

    // `convert --to grbr` refuses old-build match.
    let grbr_path = dir.path().join("out.grbr");
    let grbr_out = mechcore()
        .args(["convert"])
        .arg(&match_path)
        .args(["--to", "grbr"])
        .arg(&grbr_path)
        .output()
        .unwrap();
    assert_eq!(grbr_out.status.code(), Some(3));
}

#[test]
fn migrate_write_with_unwritable_report_never_mutates_document() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old_layout.yaml");
    let raw = sample_old_layout_yaml();
    fs::write(&path, &raw).unwrap();

    let bad_report = dir.path().join("missing-dir").join("report.json");
    let output = mechcore()
        .args(["migrate", "--write", "--report"])
        .arg(&bad_report)
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(output.stdout, b"");
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    assert!(!bad_report.exists());
}
