//! The conversion matrix: projecting input, encoding it, and fighting it are
//! separate operations, with one layout shared by their execution paths.

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(input: &Path, to: &str, output: Option<&Path>, options: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mechcore"));
    command.arg("convert").arg(input).args(["--to", to]);
    if let Some(output) = output {
        command.arg(output);
    }
    command.args(options).output().unwrap()
}

fn converted(input: &Path, to: &str, output: Option<&Path>, options: &[&str]) -> Value {
    let answer = run(input, to, output, options);
    assert!(
        answer.status.success(),
        "{}",
        String::from_utf8_lossy(&answer.stderr)
    );
    serde_json::from_slice(&answer.stdout).unwrap()
}

fn layout(at: &Path) {
    let input =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marksman-vs-arclight.yaml");
    let mut layout = mechcore_document::parse_yaml(&fs::read(input).unwrap()).unwrap();
    layout.seed = Some(7);
    layout.map_id = Some(1021);
    layout.round = 3;
    fs::write(at, mechcore_document::canonical_yaml(layout).unwrap()).unwrap();
}

#[test]
fn parallel_conversion_preserves_the_recorded_fight() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("crowd.yaml");
    let file = dir.path().join("crowd.mcfr");
    let side = "
  units:
  - {name: crawler, index: 0, position: {x: -45, y: -30}}
  - {name: crawler, index: 1, position: {x: 45, y: -30}}";
    fs::write(
        &input,
        format!("kind: layout\nseed: 7\nround: 1\nblue:{side}\nred:{side}\n"),
    )
    .unwrap();
    let serial = converted(&input, "mcfr", None, &[]);
    let parallel = converted(&input, "mcfr", Some(&file), &["--parallel", "4"]);
    assert_eq!(serial["hashes"], parallel["hashes"]);
    let projected = run(&file, "fight", None, &[]);
    let computed = run(&input, "fight", None, &["--parallel", "1"]);
    assert!(projected.status.success() && computed.status.success());
    assert_eq!(projected.stdout, computed.stdout);
}

#[test]
fn synthetic_replay_and_recording_share_the_same_layout_and_simulation() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.yaml");
    let grbr = dir.path().join("input.grbr");
    let mcfr = dir.path().join("input.mcfr");
    let fight = dir.path().join("fight.yaml");
    let projected = dir.path().join("projected.yaml");
    let encoded = dir.path().join("encoded.grbr");
    layout(&input);
    converted(&input, "grbr", Some(&grbr), &[]);
    let report = converted(&input, "mcfr", Some(&mcfr), &[]);
    converted(&mcfr, "fight", Some(&fight), &[]);
    for source in [&grbr, &fight, &mcfr] {
        converted(source, "layout", Some(&projected), &["--force"]);
        assert_eq!(fs::read(&input).unwrap(), fs::read(&projected).unwrap());
    }
    for source in [&fight, &mcfr] {
        converted(source, "grbr", Some(&encoded), &["--force"]);
        assert_eq!(fs::read(&grbr).unwrap(), fs::read(&encoded).unwrap());
    }
    for source in [&grbr, &fight] {
        let result = converted(source, "mcfr", None, &[]);
        assert_eq!(
            result["hashes"]["result_hash"],
            report["hashes"]["result_hash"]
        );
    }
    let from_grbr = dir.path().join("grbr-fight.yaml");
    converted(&grbr, "fight", Some(&from_grbr), &["--round", "3"]);
    assert_eq!(fs::read(&fight).unwrap(), fs::read(&from_grbr).unwrap());
    let answer = run(&mcfr, "layout", None, &[]);
    assert!(answer.status.success());
    assert_eq!(answer.stdout, fs::read(&input).unwrap());
}

#[test]
fn conversion_options_are_refused_before_acquiring_a_game() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.yaml");
    let grbr = dir.path().join("input.grbr");
    let mcfr = dir.path().join("input.mcfr");
    let fight = dir.path().join("fight.yaml");
    let output = dir.path().join("output");
    layout(&input);
    converted(&input, "grbr", Some(&grbr), &[]);
    converted(&input, "mcfr", Some(&mcfr), &[]);
    converted(&mcfr, "fight", Some(&fight), &[]);
    for (source, to) in [
        (&input, "grbr"),
        (&grbr, "layout"),
        (&fight, "layout"),
        (&mcfr, "fight"),
        (&mcfr, "layout"),
        (&mcfr, "grbr"),
    ] {
        for backend in ["simulator", "game"] {
            let answer = run(source, to, Some(&output), &["--backend", backend]);
            assert_eq!(answer.status.code(), Some(2));
            assert!(
                String::from_utf8_lossy(&answer.stderr)
                    .contains("--backend belongs to a computation")
            );
            assert!(!output.exists());
        }
    }
    for (source, to, flag, value) in [
        (&input, "mcfr", "--parallel", "0"),
        (&mcfr, "fight", "--parallel", "2"),
        (&fight, "layout", "--parallel", "2"),
        (&input, "grbr", "--parallel", "2"),
        (&input, "html", "--parallel", "2"),
        (&fight, "mcfr", "--round", "3"),
        (&mcfr, "layout", "--round", "3"),
        (&input, "grbr", "--round", "3"),
        (&grbr, "match", "--round", "3"),
        (&grbr, "mcfr", "--seed", "7"),
        (&fight, "mcfr", "--seed", "7"),
        (&mcfr, "grbr", "--seed", "7"),
    ] {
        let answer = run(source, to, Some(&output), &[flag, value]);
        assert_eq!(
            answer.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&answer.stderr)
        );
        assert!(!output.exists());
    }
    let game = run(
        &input,
        "mcfr",
        Some(&output),
        &["--backend", "game", "--parallel", "2"],
    );
    assert_eq!(game.status.code(), Some(2));
    assert!(!output.exists());
    for source in [&fight, &mcfr] {
        assert_eq!(
            run(source, "match", Some(&output), &[]).status.code(),
            Some(3)
        );
    }
    for source in [&input, &grbr, &fight, &mcfr] {
        for backend in ["simulator", "game"] {
            let answer = run(source, "html", Some(&output), &["--backend", backend]);
            assert_eq!(answer.status.code(), Some(2));
            assert!(
                String::from_utf8_lossy(&answer.stderr).contains("--backend does not apply to it")
            );
            assert!(!output.exists());
        }
        assert_eq!(run(source, "html", None, &[]).status.code(), Some(2));
    }
    for (source, flag, value) in [
        (&input, "--round", "3"),
        (&fight, "--round", "3"),
        (&mcfr, "--round", "3"),
        (&grbr, "--seed", "7"),
        (&fight, "--seed", "7"),
        (&mcfr, "--seed", "7"),
    ] {
        let answer = run(source, "html", Some(&output), &[flag, value]);
        assert_eq!(answer.status.code(), Some(2));
        assert!(!output.exists());
    }
    fs::write(&output, "existing").unwrap();
    assert_eq!(
        run(&input, "html", Some(&output), &[]).status.code(),
        Some(3)
    );
    assert_eq!(fs::read_to_string(&output).unwrap(), "existing");
    converted(&input, "html", Some(&output), &["--force"]);
}

#[test]
fn convert_expanded_writes_sub_effects_for_layout_fight_and_match_and_refuses_others() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("layout.yaml");
    fs::write(
        &input,
        "kind: layout\nseed: 7\nround: 3\nblue:\n  units:\n  - {name: marksman, index: 0, position: {x: 0, y: -50}}\n  battle_skills:\n  - {name: orbital_bombardment, positions: [{x: 0, y: 120}]}\nred:\n  units:\n  - {name: arclight, index: 0, position: {x: 0, y: -50}}\n",
    )
    .unwrap();

    let fight_file = dir.path().join("fight.expanded.yaml");
    converted(&input, "fight", Some(&fight_file), &["--expanded"]);
    let exp_fight_text = fs::read_to_string(&fight_file).unwrap();
    assert!(exp_fight_text.contains("sub_effects:"));

    let mcfr_file = dir.path().join("fight.mcfr");
    converted(&input, "mcfr", Some(&mcfr_file), &[]);
    let fight_from_mcfr = run(&mcfr_file, "fight", None, &["--expanded"]);
    assert!(fight_from_mcfr.status.success());
    assert_eq!(
        String::from_utf8(fight_from_mcfr.stdout).unwrap(),
        exp_fight_text
    );

    let exp_layout_from_fight = run(&fight_file, "layout", None, &["--expanded"]);
    assert!(exp_layout_from_fight.status.success());
    let exp_layout_text = String::from_utf8(exp_layout_from_fight.stdout).unwrap();
    assert!(exp_layout_text.contains("sub_effects:"));
    assert_eq!(
        mechcore_document::parse_yaml(exp_layout_text.as_bytes()).unwrap(),
        mechcore_document::parse_yaml(&fs::read(&input).unwrap()).unwrap()
    );
    let exp_layout_from_mcfr = run(&mcfr_file, "layout", None, &["--expanded"]);
    assert!(exp_layout_from_mcfr.status.success());
    assert_eq!(
        String::from_utf8(exp_layout_from_mcfr.stdout).unwrap(),
        exp_layout_text
    );

    let match_path = generate_match(dir.path(), 7, 1001, 1);
    let grbr = dir.path().join("match.grbr");
    converted(&match_path, "grbr", Some(&grbr), &[]);
    let exp_match = dir.path().join("match.expanded.yaml");
    converted(&grbr, "match", Some(&exp_match), &["--expanded"]);
    assert!(
        fs::read_to_string(&exp_match)
            .unwrap()
            .contains("tech_loadout:\n")
    );

    for bad_to in ["mcfr", "grbr", "html"] {
        let out_path = dir.path().join(format!("bad.{bad_to}"));
        let refused = run(&input, bad_to, Some(&out_path), &["--expanded"]);
        assert_eq!(refused.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("--expanded"),
            "{}",
            String::from_utf8_lossy(&refused.stderr)
        );
        assert!(!out_path.exists());
    }
}

#[test]
fn converting_battle_inputs_to_html_writes_offline_player_pages() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.yaml");
    let grbr = dir.path().join("input.grbr");
    let mcfr = dir.path().join("input.mcfr");
    let fight = dir.path().join("fight.yaml");
    layout(&input);
    converted(&input, "grbr", Some(&grbr), &[]);
    converted(&input, "mcfr", Some(&mcfr), &[]);
    converted(&mcfr, "fight", Some(&fight), &[]);

    let read_timeline = |page: &Path| -> Value {
        let html = fs::read_to_string(page).unwrap();
        assert!(html.starts_with("<!doctype html>"));
        assert!(!html.contains("{{"));
        let marker = r#"<script id="timeline" type="application/json">"#;
        let start = html.find(marker).unwrap() + marker.len();
        let end = start + html[start..].find("</script>").unwrap();
        serde_json::from_str(&html[start..end]).unwrap()
    };

    let from_layout = dir.path().join("layout.html");
    let layout_report = converted(&input, "html", Some(&from_layout), &[]);
    assert_eq!(layout_report["schema"], "mechcore.convert-html-result");
    assert_eq!(layout_report["from"], "layout");
    assert_eq!(layout_report["to"], "html");
    let baseline = read_timeline(&from_layout);

    for (kind_name, source, opts) in [
        ("grbr", &grbr, vec![]),
        ("grbr", &grbr, vec!["--round", "3"]),
        ("fight", &fight, vec![]),
        ("mcfr", &mcfr, vec![]),
    ] {
        let page = dir.path().join(format!("{kind_name}-{}.html", opts.len()));
        let report = converted(source, "html", Some(&page), &opts);
        assert_eq!(report["from"], kind_name);
        assert_eq!(report["to"], "html");
        let page_timeline = read_timeline(&page);
        assert_eq!(page_timeline["round"], baseline["round"]);
        assert_eq!(page_timeline["ticks"], baseline["ticks"]);
    }

    let refused = run(&from_layout, "layout", None, &[]);
    assert_eq!(refused.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("html file converts to nothing"));
}

#[test]
fn publishing_an_mcfr_rejects_a_unit_that_disagrees_with_its_identity() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.yaml");
    let mcfr = dir.path().join("input.mcfr");
    let unmapped = dir.path().join("unmapped.mcfr");
    layout(&input);
    converted(&input, "mcfr", Some(&mcfr), &[]);
    let recording = mechcore_mcfr::McfrReader::open(&mcfr).unwrap();
    let mut writer = mechcore_mcfr::McfrWriter::create(
        &unmapped,
        recording.producer(),
        recording.game_build(),
        recording.context(),
        recording.layout(),
    )
    .unwrap();
    for tick in 1..=recording.tick_count() {
        let mut slice = recording.tick(tick).unwrap();
        for unit in &mut slice.state.live_units {
            unit.unit_type_id = 999_999;
        }
        writer.append_tick(slice.state, &slice.events).unwrap();
    }
    let error = writer
        .finish(recording.settlement(), recording.identities())
        .unwrap_err();
    assert!(
        error.to_string().contains("disagrees with its identity"),
        "{error}"
    );
    assert!(!unmapped.exists());
    let answer = run(&mcfr, "layout", None, &[]);
    assert!(
        answer.status.success(),
        "{}",
        String::from_utf8_lossy(&answer.stderr)
    );
    assert_eq!(answer.stdout, fs::read(input).unwrap());
}

fn generate_match(dir: &Path, seed: i32, map: i32, max_round: i32) -> std::path::PathBuf {
    let bot = dir.join("conv_bot.py");
    if !bot.exists() {
        fs::write(
            &bot,
            r"import json
while True:
    try:
        line = input()
    except EOFError:
        break
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg['method'] == 'initialize':
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': {'name': 'conv'}}), flush=True)
    elif msg['method'] == 'solve':
        p = msg['params']['problem']
        side = msg['params']['side']
        st = p['state']
        if st['round'] == 0:
            off = st[side]['offers'][0]
            acts = [{'type': 'choose_advance_team', 'index': 0, 'name': off['team'], 'specialist': off['specialist']}]
        else:
            offers = st.get('reinforce_offers') or []
            acts = [{'type': 'choose_reinforce_item', 'index': len(offers) - 1, 'name': offers[-1]['name']}] if offers else []
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': {'actions': acts}}), flush=True)
",
        )
        .unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .current_dir(dir)
        .args([
            "arena",
            "new",
            "--seed",
            &seed.to_string(),
            "--map",
            &map.to_string(),
            "--max-round",
            &max_round.to_string(),
            "--blue",
            "python3 conv_bot.py",
            "--red",
            "python3 conv_bot.py",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = dir.join("match.yaml");
    fs::write(&path, out.stdout).unwrap();
    path
}

fn assert_round_conversion(path: &Path, round: Option<&str>, directory: &Path) {
    let layout = directory.join("round.yaml");
    let direct = directory.join("direct.yaml");
    let via_layout = directory.join("via-layout.yaml");
    let mut select_opts = vec!["--force"];
    let mut fight_opts = vec!["--force"];
    let mut rec_opts = vec![];
    if let Some(round) = round {
        select_opts.extend(["--round", round]);
        fight_opts.extend(["--round", round]);
        rec_opts.extend(["--round", round]);
    }
    converted(path, "layout", Some(&layout), &select_opts);
    let report = converted(path, "fight", Some(&direct), &fight_opts);
    assert_eq!(report["round"], if round.is_some() { 1 } else { 2 });
    converted(&layout, "fight", Some(&via_layout), &["--force"]);
    assert_eq!(fs::read(&direct).unwrap(), fs::read(&via_layout).unwrap());
    let direct_mcfr = converted(path, "mcfr", None, &rec_opts);
    let projected_mcfr = converted(&layout, "mcfr", None, &[]);
    assert_eq!(
        direct_mcfr["hashes"]["result_hash"],
        projected_mcfr["hashes"]["result_hash"]
    );
}

#[test]
fn converting_a_match_selects_a_round_then_fights_its_projected_layout() {
    let directory = tempfile::tempdir().unwrap();
    let path = generate_match(directory.path(), 12345, 1011, 2);
    let layout_path = directory.path().join("round.yaml");

    let mut opening_only = mechcore_document::r#match::read(&fs::read(&path).unwrap())
        .unwrap()
        .unwrap();
    opening_only.result = None;
    opening_only.turns.clear();
    opening_only.blue.opening.choose = None;
    opening_only.red.opening.choose = None;
    let empty_path = directory.path().join("opening_only.yaml");
    fs::write(
        &empty_path,
        mechcore_document::r#match::canonical_yaml(&opening_only).unwrap(),
    )
    .unwrap();
    let empty = run(&empty_path, "layout", Some(&layout_path), &[]);
    assert!(!empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stderr).contains("no deployment round"));

    let explicit = directory.path().join("explicit.yaml");
    converted(&path, "layout", Some(&layout_path), &[]);
    converted(&path, "layout", Some(&explicit), &["--round", "2"]);
    assert_eq!(
        fs::read(&layout_path).unwrap(),
        fs::read(&explicit).unwrap()
    );
    let missing = run(&path, "layout", None, &["--round", "99"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no round 99"));

    let replay = directory.path().join("match.grbr");
    converted(&path, "grbr", Some(&replay), &[]);
    for source in [&path, &replay] {
        for round in [None, Some("1")] {
            assert_round_conversion(source, round, directory.path());
        }
    }

    let direct = directory.path().join("direct.yaml");
    let mut suffix = mechcore_document::r#match::read(&fs::read(&path).unwrap())
        .unwrap()
        .unwrap();
    suffix.has_opening = false;
    suffix.blue.opening.choose = None;
    suffix.red.opening.choose = None;
    suffix.turns.retain(|turn| turn.round == 2);
    fs::write(
        &path,
        mechcore_document::r#match::canonical_yaml(&suffix).unwrap(),
    )
    .unwrap();
    converted(&path, "fight", Some(&direct), &["--force"]);
    let report = converted(&direct, "layout", Some(&layout_path), &["--force"]);
    assert_eq!(report["round"], 2);
}

#[test]
fn repeated_reinforcement_and_paid_upgrade_order_on_grbr_conversion() {
    use mechcore_document::r#match::{self as match_doc, Action};
    let directory = tempfile::tempdir().unwrap();
    let path = generate_match(directory.path(), 12345, 1011, 2);

    // Repeated reinforcement choice in round 2 must be refused on GRBR export with no file written.
    let raw = fs::read_to_string(&path).unwrap();
    let round_hdr = "kind: action\nround: 2\nblue:\n";
    let at = raw.find(round_hdr).unwrap() + round_hdr.len();
    let answer = &raw[at..=at + raw[at..].find('\n').unwrap()];
    assert!(answer.contains("refund_"), "{answer}");
    let bad_path = directory.path().join("bad_reinf.yaml");
    fs::write(&bad_path, format!("{}{answer}{}", &raw[..at], &raw[at..])).unwrap();
    let replay_out = directory.path().join("m.grbr");
    let refused = run(&bad_path, "grbr", Some(&replay_out), &[]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("one answer"));
    assert!(!replay_out.exists());

    // Paid UpgradeUnit before UseEquipment survives formatting and match <-> GRBR round trip.
    let mut game = match_doc::read(raw.as_bytes()).unwrap().unwrap();
    let turn = &mut game.turns[0];
    let unit = &mut turn.state.blue.units[0];
    let index = unit.index;
    let mut bar = unit.exp.unwrap();
    bar.current = bar.maximum;
    unit.exp = Some(bar);
    turn.state.blue.equipments.push(13_030_004);
    turn.actions.blue = vec![
        Action::UpgradeUnit { index },
        Action::UseEquipment {
            equipment: 13_030_004,
            index,
        },
    ];
    let historical = turn.actions.blue.clone();
    fs::write(&path, match_doc::canonical_yaml(&game).unwrap()).unwrap();

    let actions = |p: &Path| {
        match_doc::read(&fs::read(p).unwrap())
            .unwrap()
            .unwrap()
            .turns
            .remove(0)
            .actions
            .blue
    };
    let format_write = |p: &Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_mechcore"))
            .args(["format", p.to_str().unwrap(), "--write"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    format_write(&path);
    assert_eq!(actions(&path), historical);
    let formatted = fs::read(&path).unwrap();
    format_write(&path);
    assert_eq!(fs::read(&path).unwrap(), formatted);

    let native = directory.path().join("paid.grbr");
    let converted_back = directory.path().join("converted.yaml");
    converted(&path, "grbr", Some(&native), &[]);
    converted(&native, "match", Some(&converted_back), &[]);
    assert_eq!(actions(&converted_back), historical);
    let from_replay = fs::read(&converted_back).unwrap();
    format_write(&converted_back);
    assert_eq!(fs::read(&converted_back).unwrap(), from_replay);
}
