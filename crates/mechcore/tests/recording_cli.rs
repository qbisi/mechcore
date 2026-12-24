#![cfg(feature = "mechabellum-tests")]
use std::{fs, path::PathBuf, process::Command};

use mechcore_mcfr::{HASH_PROFILE, McfrReader, McfrWriter};

#[test]
fn converting_a_layout_to_mcfr_writes_it_and_prints_the_result() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("fight.mcfr");
    let layout =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marksman-vs-arclight.yaml");
    let command = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["convert", "--to", "mcfr"])
        .arg(layout)
        .arg("--seed")
        .arg("7")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        command.status.success(),
        "{}",
        String::from_utf8_lossy(&command.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&command.stdout).unwrap();
    assert_eq!(report["seed"], 7);
    assert_eq!(report["output"], output.to_str().unwrap());
    assert!(report["winner"].is_string());
    assert!(report["profiling"]["file_size_bytes"].is_number());
    // No shield or terrain appears in this fight, so their tables are left out.
    assert_eq!(
        report["profiling"]["member_sizes_bytes"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "buildings.parquet",
            "events.parquet",
            "formations.parquet",
            "identities.json",
            "layout.json",
            "meta.json",
            "projectiles.parquet",
            "statistics.parquet",
            "ticks.parquet",
            "units.parquet",
        ]
    );
    McfrReader::open(output).unwrap();
}

#[test]
fn converting_without_an_output_answers_the_result_and_writes_nothing() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout = directory.path().join("layout.yaml");
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marksman-vs-arclight.yaml"),
        &layout,
    )
    .unwrap();
    let command = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["convert", "--to", "mcfr"])
        .arg(&layout)
        .arg("--seed")
        .arg("7")
        .output()
        .unwrap();
    assert!(
        command.status.success(),
        "{}",
        String::from_utf8_lossy(&command.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&command.stdout).unwrap();
    assert_eq!(report["schema"], "mechcore.simulation-result");
    assert!(report.get("output").is_none());
    assert!(report["hashes"].get("scenario_hash").is_none());
    assert!(report["hashes"]["result_hash"].is_string());
    assert!(report["teams"].is_array());
    assert!(report["profiling"]["generation_duration_milliseconds"].is_number());
    assert!(report["profiling"]["simulation_to_real_time_rate"].is_number());
    let profiling = &report["profiling"];
    let phases = &profiling["phases_milliseconds"];
    let phase_sum: f64 = ["prepare", "step", "snapshot", "record", "finish"]
        .iter()
        .map(|phase| phases[phase].as_f64().unwrap())
        .sum();
    assert!(
        phase_sum
            <= profiling["generation_duration_milliseconds"]
                .as_f64()
                .unwrap()
    );
    assert!(
        profiling["unit_ticks"].as_u64().unwrap() >= profiling["peak_live_units"].as_u64().unwrap()
    );
    assert!(profiling["peak_live_units"].as_u64().unwrap() >= 2);
    assert!(
        profiling["step_microseconds_per_unit_tick"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    assert!(profiling["slowest_step"]["tick"].as_u64().unwrap() >= 1);
    assert!(report["profiling"].get("file_size_bytes").is_none());
    assert!(report["profiling"].get("member_sizes_bytes").is_none());
    assert!(!layout.with_extension("mcfr").exists());
}

#[test]
fn verify_reports_the_first_divergent_tick_of_each_recording() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let recording_path = directory.path().join("equal.mcfr");
    let divergent_path = directory.path().join("divergent.mcfr");
    let layout =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marksman-vs-arclight.yaml");
    let generated = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["convert", "--to", "mcfr"])
        .arg(&layout)
        .arg("--seed")
        .arg("7")
        .arg(&recording_path)
        .output()
        .unwrap();
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );

    let recording = McfrReader::open(&recording_path).unwrap();
    let mut writer = McfrWriter::create(
        &divergent_path,
        recording.producer(),
        recording.game_build(),
        recording.context(),
        recording.layout(),
    )
    .unwrap();
    for tick in 1..=recording.tick_count() {
        let mut slice = recording.tick(tick).unwrap();
        if tick == 1 {
            slice.state.live_units[0].life.current -= 1;
        }
        writer.append_tick(slice.state, &slice.events).unwrap();
    }
    let divergent_hashes = writer
        .finish(recording.settlement(), recording.identities())
        .unwrap();
    assert_ne!(divergent_hashes.result_hash, recording.hashes().result_hash);

    drop(recording);

    let compared = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("verify")
        .arg(&recording_path)
        .arg(&divergent_path)
        .output()
        .unwrap();
    assert!(!compared.status.success());
    assert_eq!(compared.stderr, [] as [u8; 0]);
    // One report per recording, in the order they were named.
    let reports: Vec<serde_json::Value> = String::from_utf8(compared.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(reports.len(), 2);
    let [equal, divergent] = &reports[..] else {
        unreachable!()
    };
    assert_eq!(equal["schema"], "mechcore.verify-result");
    assert_eq!(equal["kind"], "mcfr");
    assert_eq!(equal["valid"], true);
    assert!(equal.get("error").is_none());
    assert_eq!(equal["comparison"]["schema"], "mechcore.sim-compare-result");
    assert!(equal["comparison"]["first_divergence"].is_null());
    assert_eq!(divergent["valid"], false);
    assert!(
        divergent["error"].as_str().unwrap().contains("tick 1"),
        "{divergent}"
    );
    assert_eq!(divergent["comparison"]["equal"], false);
    assert_eq!(divergent["comparison"]["first_divergence"], 1);
    assert_eq!(
        divergent["comparison"]["divergent_tick"]["recording"]["tick"],
        1
    );
    assert_eq!(
        divergent["comparison"]["divergent_tick"]["simulation"]["tick"],
        1
    );
}

/// A recording converts to the fight document it records, and a layout to
/// the one the simulator fights it into: the same document, since the
/// simulator wrote the recording.
#[test]
fn a_recording_and_its_layout_convert_to_one_fight_document() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout = directory.path().join("deployment.yaml");
    let recording = directory.path().join("fight.mcfr");
    let written = directory.path().join("fight.yaml");
    fs::write(
        &layout,
        r"
kind: layout
round: 1
seed: 4242
blue:
  units:
    - {name: marksman, index: 0, position: {x: -60, y: -100}}
    - {name: marksman, index: 3, position: {x: 0, y: -100}}
    - {name: marksman, index: 7, position: {x: 60, y: -100}}
red:
  units:
    - {name: arclight, index: 2, position: {x: 0, y: -60}}
",
    )
    .unwrap();
    let mechcore = |arguments: &[&std::ffi::OsStr]| {
        Command::new(env!("CARGO_BIN_EXE_mechcore"))
            .env(
                "MECHCORE_PACK",
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
            )
            .args(arguments)
            .output()
            .unwrap()
    };
    let recorded = mechcore(&[
        "convert".as_ref(),
        layout.as_os_str(),
        "--to".as_ref(),
        "mcfr".as_ref(),
        recording.as_os_str(),
    ]);
    assert!(recorded.status.success());

    let from_recording = mechcore(&[
        "convert".as_ref(),
        recording.as_os_str(),
        "--to".as_ref(),
        "fight".as_ref(),
    ]);
    assert!(
        from_recording.status.success(),
        "{}",
        String::from_utf8_lossy(&from_recording.stderr)
    );
    let document = String::from_utf8(from_recording.stdout).unwrap();
    // The simulator wrote the recording, so the document says so.
    assert!(document.contains("\nsource: simulator\n"), "{document}");
    assert!(document.contains("\nticks: "), "{document}");
    assert!(document.contains(&format!("\nhash: {HASH_PROFILE}:")));
    // Blue alone stands, so red's core takes the three deployed level 1
    // Marksmen's scores and blue's takes nothing.
    let parsed = mechcore_document::fight::parse_yaml(document.as_bytes()).unwrap();
    assert_eq!(parsed.outcome.red.core_damage, 300);
    assert_eq!(parsed.outcome.blue.core_damage, 0);
    // The Arclight fell to the Marksmen, and its experience went to them.
    assert!(parsed.outcome.blue.units.iter().any(|unit| unit.exp > 0));

    let from_layout = mechcore(&[
        "convert".as_ref(),
        layout.as_os_str(),
        "--to".as_ref(),
        "fight".as_ref(),
        written.as_os_str(),
    ]);
    assert!(from_layout.status.success());
    let report: serde_json::Value = serde_json::from_slice(&from_layout.stdout).unwrap();
    assert_eq!(report["schema"], "mechcore.convert-fight-result");
    assert_eq!(report["source"], "simulator");
    assert_eq!(fs::read_to_string(&written).unwrap(), document);

    // The document is in normal form, equal to itself, and has a shape.
    let formatted = mechcore(&["format".as_ref(), written.as_os_str()]);
    assert_eq!(String::from_utf8(formatted.stdout).unwrap(), document);
    let compared = mechcore(&["diff".as_ref(), written.as_os_str(), written.as_os_str()]);
    assert_eq!(compared.status.code(), Some(0));
    let report: serde_json::Value = serde_json::from_slice(&compared.stdout).unwrap();
    assert_eq!(report["schema"], "mechcore.fight-diff-result");
    let changed = directory.path().join("changed.yaml");
    fs::write(
        &changed,
        document.replace("core_damage: 300", "core_damage: 299"),
    )
    .unwrap();
    let compared = mechcore(&["diff".as_ref(), written.as_os_str(), changed.as_os_str()]);
    assert_eq!(compared.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&compared.stdout).unwrap();
    assert_eq!(report["differences"][0]["path"], "/outcome/red/core_damage");
}

#[test]
fn a_formation_opens_the_simulated_fight_with_the_experience_its_layout_brings() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/experience.yaml");
    let recording = directory.path().join("fight.mcfr");
    let recorded = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["convert".as_ref(), layout.as_os_str()])
        .args(["--to", "mcfr"])
        .arg(&recording)
        .args(["--seed", "4242"])
        .output()
        .unwrap();
    assert!(
        recorded.status.success(),
        "{}",
        String::from_utf8_lossy(&recorded.stderr)
    );
    let read = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("convert")
        .arg(&recording)
        .args(["--to", "fight"])
        .output()
        .unwrap();
    let document = String::from_utf8(read.stdout).unwrap();
    assert!(
        read.status.success(),
        "{document}{}",
        String::from_utf8_lossy(&read.stderr)
    );
    // Each formation opens holding what the layout says, as the game's
    // recording of this layout does: the Marksmen gain the Arclight's
    // experience, and the Arclight ends with what it opened with.
    let parsed: yaml_serde::Value = yaml_serde::from_str(&document).unwrap();
    assert_eq!(parsed["blue"]["units"][0]["level"].as_i64(), Some(2));
    assert_eq!(parsed["blue"]["units"][0]["exp"].as_str(), Some("700/1465"));
    assert_eq!(
        parsed["outcome"]["blue"]["units"][0]["exp"].as_u64(),
        Some(900)
    );
    assert_eq!(parsed["red"]["units"][0]["exp"].as_str(), Some("300/750"));
    assert!(parsed["outcome"]["red"].get("units").is_none());
    assert_eq!(parsed["blue"]["units"].as_sequence().unwrap().len(), 1);
}

/// The fight document the simulator fights a small layout into, written by
/// `convert --to fight`.
fn simulated_fight(directory: &std::path::Path) -> String {
    let layout = directory.join("deployment.yaml");
    fs::write(
        &layout,
        r"
kind: layout
round: 1
seed: 4242
blue:
  units:
    - {name: marksman, index: 0, position: {x: -60, y: -100}}
    - {name: marksman, index: 3, position: {x: 0, y: -100}}
red:
  units:
    - {name: arclight, index: 2, position: {x: 0, y: -60}}
",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args([
            "convert".as_ref(),
            layout.as_os_str(),
            "--to".as_ref(),
            "fight".as_ref(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

/// Writes `text` as `name` and verifies it: the exit code and the report.
fn verify_text(
    directory: &std::path::Path,
    name: &str,
    text: &str,
) -> (Option<i32>, serde_json::Value) {
    let path = directory.join(name);
    fs::write(&path, text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    (
        output.status.code(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

/// A fight document is checked by fighting its projection with its seed and
/// comparing the result it states with the one the simulator arrives at.
#[test]
fn verify_fights_a_fight_document_again_and_names_what_differs() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let document = simulated_fight(directory.path());
    let verify = |name: &str, text: &str| verify_text(directory.path(), name, text);

    // What the simulator wrote, it arrives at again.
    let (code, report) = verify("fight.yaml", &document);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["schema"], "mechcore.verify-result");
    assert_eq!(report["kind"], "fight");
    assert_eq!(report["valid"], true);
    assert_eq!(
        report["compared"],
        serde_json::json!(["outcome", "trajectory"])
    );
    assert_eq!(report["differences"], serde_json::json!([]));

    // One unit's experience moved: that path, both values.
    let mut value: yaml_serde::Value = yaml_serde::from_str(&document).unwrap();
    let exp = value["outcome"]["blue"]["units"][0]["exp"]
        .as_u64()
        .unwrap();
    value["outcome"]["blue"]["units"][0]["exp"] = (exp + 1).into();
    let moved = yaml_serde::to_string(&value).unwrap();
    let (code, report) = verify("exp.yaml", &moved);
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(report["valid"], false);
    let differences = report["differences"].as_array().unwrap();
    assert_eq!(differences.len(), 1, "{report}");
    let path = differences[0]["path"].as_str().unwrap();
    assert!(path.starts_with("/outcome/blue/units/"), "{path}");
    assert!(path.ends_with("/exp"), "{path}");
    assert_ne!(differences[0]["expected"], differences[0]["actual"]);
    assert!(report["error"].as_str().unwrap().contains(path), "{report}");

    // The trajectory's hash moved: the hash, and nothing else.
    let prefix = format!("hash: {HASH_PROFILE}:");
    let hash = document.find(&prefix).unwrap() + prefix.len();
    let flipped = if &document[hash..=hash] == "0" {
        "1"
    } else {
        "0"
    };
    let rehashed = format!("{}{flipped}{}", &document[..hash], &document[hash + 1..]);
    let (code, report) = verify("hash.yaml", &rehashed);
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(report["differences"][0]["path"], "/hash");
    assert_eq!(report["differences"].as_array().unwrap().len(), 1);

    // A document without a trajectory is held to its outcome alone.
    let ticks = document.find("\nticks: ").unwrap();
    let outcome_alone = &document[..=ticks];
    let (code, report) = verify("outcome.yaml", outcome_alone);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["compared"], serde_json::json!(["outcome"]));
}

/// An assert is checked by asking the simulator's recording its query, and
/// one whose rows nobody recorded does not verify.
#[test]
fn verify_asks_each_assert_of_the_recording() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let document = simulated_fight(directory.path());
    let verify = |name: &str, text: &str| verify_text(directory.path(), name, text);
    let with = |rows: &str| {
        document.replace(
            "\nticks:",
            &format!("\nasserts:\n- sql: |-\n    SELECT count(*)\n    FROM events\n    WHERE type = 'unit_died'{rows}\nticks:"),
        )
    };

    // Unrecorded: the report names the assert and how to record it.
    let (code, report) = verify("unrecorded.yaml", &with(""));
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(
        report["compared"],
        serde_json::json!(["outcome", "asserts", "trajectory"])
    );
    assert_eq!(report["differences"][0]["path"], "/asserts/0/rows");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("missing assertion rows must be populated from a live-game recording"),
        "{report}"
    );
    let deaths = &report["differences"][0]["actual"][0][0];

    // Recorded as the fight answers it, it verifies; one count off does not.
    let (code, report) = verify("asserted.yaml", &with(&format!("\n  rows: [[{deaths}]]")));
    assert_eq!(code, Some(0), "{report}");
    let wrong = deaths.as_i64().unwrap() + 1;
    let (code, report) = verify("wrong.yaml", &with(&format!("\n  rows: [[{wrong}]]")));
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(report["differences"][0]["path"], "/asserts/0/rows/0/0");
}

/// A game's fight is compared on its result and its trajectory alike.
#[test]
fn verify_compares_a_game_fight() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let replay = simulated_fight(directory.path()).replace("source: simulator", "source: game");
    let verify = |name: &str, text: &str| verify_text(directory.path(), name, text);

    let (code, report) = verify("game.yaml", &replay);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["source"], "game");
    assert_eq!(
        report["compared"],
        serde_json::json!(["outcome", "trajectory"])
    );
    let (code, report) = verify(
        "game-damage.yaml",
        &replay.replacen("core_damage: 0", "core_damage: 1", 1),
    );
    assert_eq!(code, Some(1), "{report}");
    assert!(
        report["differences"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("/core_damage"),
        "{report}"
    );
}

/// A fight document converts to the recording of the fight it states: its
/// projection, fought with its own seed, lands on the hash it states.
#[test]
fn a_fight_converts_to_the_recording_it_pins() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let fight = directory.path().join("fight.yaml");
    fs::write(&fight, simulated_fight(directory.path())).unwrap();
    let command = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["convert", "--to", "mcfr"])
        .arg(&fight)
        .output()
        .unwrap();
    assert!(
        command.status.success(),
        "{}",
        String::from_utf8_lossy(&command.stdout)
    );
    let report: serde_json::Value = serde_json::from_slice(&command.stdout).unwrap();
    let document: yaml_serde::Value =
        yaml_serde::from_str(&fs::read_to_string(&fight).unwrap()).unwrap();
    assert_eq!(
        report["hashes"]["result_hash"].as_str(),
        document["hash"]
            .as_str()
            .and_then(|hash| hash.strip_prefix(&format!("{HASH_PROFILE}:")))
    );
    let seeded = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PACK",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["convert", "--to", "mcfr", "--seed", "7"])
        .arg(&fight)
        .output()
        .unwrap();
    assert!(!seeded.status.success(), "a fight states its own seed");
}

/// Live-game flags (`--backend`, `--instrument`, `--update`) are usage errors.
#[test]
fn game_options_are_rejected_as_usage() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let layout =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marksman-vs-arclight.yaml");
    let layout = layout.to_str().unwrap();
    for arguments in [
        &[
            "convert",
            layout,
            "--to",
            "grbr",
            "--backend",
            "game",
            "/tmp/x.grbr",
        ][..],
        &["convert", layout, "--to", "mcfr", "--backend", "game"],
        &[
            "convert",
            layout,
            "--to",
            "mcfr",
            "--instrument",
            "target_refs",
        ],
        &["verify", "--update", layout],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
            .env(
                "MECHCORE_PACK",
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
            )
            .args(arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
    }
}
