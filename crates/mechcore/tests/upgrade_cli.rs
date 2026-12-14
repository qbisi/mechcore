use std::{fs, process::Command};

const OLD_BUILD: &str = "0.0.0.0.1";

fn mechcore() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mechcore"))
}

#[test]
fn upgrade_and_format_old_layout_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old_layout.yaml");
    let raw = format!(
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
    );
    fs::write(&path, &raw).unwrap();

    // Strict verify refuses old build.
    let verify_old = mechcore().args(["verify"]).arg(&path).output().unwrap();
    assert!(!verify_old.status.success());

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

    // `format --expanded` on old build is refused.
    let fmt_exp = mechcore()
        .args(["format", "--expanded"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(fmt_exp.status.code(), Some(3));

    // `upgrade --round 1` on a layout is a usage error (exit 2).
    let bad_round = mechcore()
        .args(["upgrade", "--round", "1"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(bad_round.status.code(), Some(2));

    // `convert --to fight` transparently upgrades old layout.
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

    // `upgrade --expanded --write` migrates in place and passes strict verify.
    let upgraded = mechcore()
        .args(["upgrade", "--expanded", "--write"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        upgraded.status.success(),
        "{}",
        String::from_utf8_lossy(&upgraded.stderr)
    );
    let written = fs::read_to_string(&path).unwrap();
    assert!(written.starts_with("# preserved layout comment\n"));
    assert!(!written.contains(OLD_BUILD));
    assert!(written.contains("basic_amplifying_core"));
    assert!(written.contains("basic_equipment_specialist"));
    assert!(written.contains("mass_produced_heavy_armor"));
    assert!(written.contains("basic_heavy_armor"));
    assert!(written.contains("sub_effects:"));

    let verify_new = mechcore().args(["verify"]).arg(&path).output().unwrap();
    assert!(
        verify_new.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_new.stderr)
    );
}

#[test]
fn upgrade_fight_recomputes_outcome_checks_asserts_and_never_writes_on_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let ok_path = dir.path().join("old_fight_ok.yaml");
    let ok_raw = format!(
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
    fs::write(&ok_path, &ok_raw).unwrap();

    // Syntactic format preserves old build & aliases and formats SQL.
    let fmt = mechcore().args(["format"]).arg(&ok_path).output().unwrap();
    assert!(
        fmt.status.success(),
        "{}",
        String::from_utf8_lossy(&fmt.stderr)
    );
    let fmt_text = String::from_utf8(fmt.stdout).unwrap();
    assert!(fmt_text.contains(OLD_BUILD));
    assert!(fmt_text.contains("small_amplifying_core"));
    assert!(fmt_text.contains("SELECT"));

    // Upgrade recomputes outcome, trajectory, sets source: simulator, verifies asserts, and passes verify.
    let up = mechcore()
        .args(["upgrade", "--write"])
        .arg(&ok_path)
        .output()
        .unwrap();
    assert!(
        up.status.success(),
        "{}",
        String::from_utf8_lossy(&up.stderr)
    );
    let upgraded_text = fs::read_to_string(&ok_path).unwrap();
    assert!(upgraded_text.starts_with("# fight header comment\n"));
    assert!(upgraded_text.contains("source: simulator"));
    assert!(!upgraded_text.contains(OLD_BUILD));
    assert!(upgraded_text.contains("basic_amplifying_core"));
    assert!(upgraded_text.contains("ticks:"));
    assert!(upgraded_text.contains("hash:"));
    assert!(!upgraded_text.contains("core_damage: 9999"));

    let verify = mechcore().args(["verify"]).arg(&ok_path).output().unwrap();
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );

    // Mismatched assert must refuse (exit 3) and leave the file untouched.
    let bad_path = dir.path().join("old_fight_bad.yaml");
    let bad_raw = ok_raw.replace("  - [2]", "  - [99]");
    fs::write(&bad_path, &bad_raw).unwrap();
    let bad_up = mechcore()
        .args(["upgrade", "--write"])
        .arg(&bad_path)
        .output()
        .unwrap();
    assert_eq!(bad_up.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&bad_up.stderr);
    assert!(stderr.contains("asserts[0]"), "{stderr}");
    assert_eq!(fs::read_to_string(&bad_path).unwrap(), bad_raw);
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
fn upgrade_and_convert_old_match_with_supply_top_up() {
    let dir = tempfile::tempdir().unwrap();
    let match_path = dir.path().join("old_match.yaml");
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

    // Upgrade (default last non-terminal round = round 1) truncates, applies aliases, and tops up supply (50 -> 100).
    let up = mechcore()
        .args(["upgrade"])
        .arg(&match_path)
        .output()
        .unwrap();
    assert!(
        up.status.success(),
        "{}",
        String::from_utf8_lossy(&up.stderr)
    );
    let up_text = String::from_utf8(up.stdout).unwrap();
    assert!(up_text.starts_with("# match header comment\n"));
    assert!(up_text.contains(&format!("build: {}", mechcore_document::game_build())));
    assert!(!up_text.contains("kind: result"));
    assert!(up_text.contains("basic_amplifying_core"));
    assert!(up_text.contains("basic_equipment_specialist"));
    assert!(up_text.contains("supply: 100"));

    // Upgraded truncated match is valid under current-build `format`.
    let up_path = dir.path().join("upgraded_match.yaml");
    fs::write(&up_path, &up_text).unwrap();
    let reformat = mechcore().args(["format"]).arg(&up_path).output().unwrap();
    assert!(
        reformat.status.success(),
        "{}",
        String::from_utf8_lossy(&reformat.stderr)
    );

    // Terminal round 2 is refused by `upgrade --round 2`.
    let bad_round = mechcore()
        .args(["upgrade", "--round", "2"])
        .arg(&match_path)
        .output()
        .unwrap();
    assert_eq!(bad_round.status.code(), Some(3));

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

    // `convert --to fight` exercises simulating an upgraded old-build match round cleanly.
    let fight_path = dir.path().join("upgraded_fight.yaml");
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
