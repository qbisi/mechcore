//! `convert --to html` exports standalone HTML pages, and `play` runs a
//! foreground local HTTP playback engine backed by two-tier caching.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

use serde_json::Value;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marksman-vs-arclight.yaml")
}

fn mechcore(arguments: &[&std::ffi::OsStr]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .args(arguments)
        .output()
        .unwrap()
}

fn ok_json(arguments: &[&std::ffi::OsStr]) -> Value {
    let output = mechcore(arguments);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn assert_offline_page(page: &Path, ticks: u64) {
    let html = fs::read_to_string(page).unwrap();
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains(r#""schema":"mechcore.timeline""#));
    assert!(html.contains(&format!(r#""ticks":{ticks},"#)));
    assert!(!html.contains("{{"));
}

fn embedded_timeline(page: &Path) -> Value {
    let html = fs::read_to_string(page).unwrap();
    let open = r#"<script id="timeline" type="application/json">"#;
    let start = html.find(open).unwrap() + open.len();
    let end = start + html[start..].find("</script>").unwrap();
    serde_json::from_str(&html[start..end]).unwrap()
}

struct LiveServer {
    child: Child,
    report: Value,
}

impl LiveServer {
    fn spawn(arguments: &[&std::ffi::OsStr], cache_dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mechcore"))
            .args(arguments)
            .env("MECHCORE_PLAY_CACHE", cache_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let report: Value = serde_json::from_str(line.trim()).unwrap_or_else(|error| {
            let status = child.wait().unwrap();
            let mut stderr = String::new();
            if let Some(mut err) = child.stderr.take() {
                let _ = err.read_to_string(&mut stderr);
            }
            panic!("invalid startup line {line:?} ({error}; status={status}; stderr={stderr})");
        });
        Self { child, report }
    }

    fn url(&self) -> &str {
        self.report["url"].as_str().unwrap()
    }

    fn get(&self, path: &str) -> (u16, String, Vec<u8>) {
        let addr = self
            .url()
            .strip_prefix("http://")
            .unwrap()
            .trim_end_matches('/');
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        stream.flush().unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        let headers = String::from_utf8_lossy(&raw[..split]).into_owned();
        let body = raw[split + 4..].to_vec();
        let status = headers
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        (status, headers, body)
    }

    fn terminate(mut self) -> std::process::ExitStatus {
        #[cfg(unix)]
        unsafe {
            libc::kill(i32::try_from(self.child.id()).unwrap(), libc::SIGTERM);
        }
        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
        }
        self.child.wait().unwrap()
    }
}

impl Drop for LiveServer {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn create_two_round_match(dir: &Path) -> (PathBuf, PathBuf) {
    let bot_path = dir.join("play_bot.py");
    fs::write(
        &bot_path,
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
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': {'name': 'play-bot'}}), flush=True)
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
            if st['round'] == 1 and side == 'blue':
                unlocked = set(st['blue']['unlocked_units'])
                pick = next(u for u in ('crawler', 'fang', 'marksman') if u not in unlocked)
                acts.append({'type': 'unlock_unit', 'name': pick})
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': {'actions': acts}}), flush=True)
",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .current_dir(dir)
        .args([
            "arena",
            "new",
            "--seed",
            "12345",
            "--map",
            "1011",
            "--max-round",
            "3",
            "--blue",
            "python3 play_bot.py",
            "--red",
            "python3 play_bot.py",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let yaml = String::from_utf8(output.stdout).unwrap();
    let r3_state = yaml.rfind("---\nkind: state").unwrap();
    let res = yaml.rfind("---\nkind: result").unwrap();
    fs::write(dir.join("three_rounds.yaml"), &yaml[..res]).unwrap();
    let match_path = dir.join("match.yaml");
    fs::write(&match_path, &yaml[..r3_state]).unwrap();

    let grbr_path = dir.join("match.grbr");
    ok_json(&[
        "convert".as_ref(),
        match_path.as_os_str(),
        "--to".as_ref(),
        "grbr".as_ref(),
        grbr_path.as_os_str(),
    ]);
    (match_path, grbr_path)
}

fn assert_round_timelines_match_state(rounds: &[Value], deployed: &str, zero_unit: &str) {
    assert!(rounds[0].get("lead_in").is_none());
    let unlocked_this_round = rounds[0]["opening"]["sides"][0]["unlocked_units"]
        .as_array()
        .unwrap();
    assert!(unlocked_this_round.iter().any(|u| u == zero_unit));
    assert_ne!(
        rounds[0]["opening"]["formations"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [Value; 0]
    );
    let roster = rounds[0]["rosters"][0].as_array().unwrap();
    let unlocked = roster.iter().find(|row| row["kind"] == zero_unit).unwrap();
    assert_eq!(unlocked["count"], 0);
    let techs = unlocked["techs"].as_array().unwrap();
    assert_ne!(techs.as_slice(), [] as [Value; 0]);
    assert!(techs.iter().all(|tech| tech["active"] == false));
    let stated = mechcore_document::opening::stated(deployed.as_bytes())
        .unwrap()
        .unwrap();
    for round in rounds {
        let number = round["round"].as_i64().unwrap();
        let turn = stated
            .turns
            .iter()
            .find(|turn| i64::from(turn.round) == number)
            .unwrap();
        assert_eq!(round["cores"][0]["begin"], turn.state.blue.reactor_core);
        assert_eq!(round["cores"][1]["begin"], turn.state.red.reactor_core);
        for core in round["cores"].as_array().unwrap() {
            assert!(core["maximum"].as_i64().unwrap() > 1);
        }
    }
    assert_eq!(
        rounds
            .iter()
            .map(|r| r["round"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2]
    );
}

#[test]
fn playing_a_match_keeps_each_completed_round() {
    let dir = tempfile::tempdir().unwrap();
    let (match_path, _) = create_two_round_match(dir.path());
    let page = dir.path().join("match.html");

    let pending_yaml = fs::read_to_string(&match_path).unwrap();
    let first_action = pending_yaml.find("---\nkind: action\nround: 1").unwrap();
    let pending_path = dir.path().join("pending.yaml");
    fs::write(&pending_path, &pending_yaml[..first_action]).unwrap();
    let pending_err = mechcore(&[
        "convert".as_ref(),
        pending_path.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        page.as_os_str(),
    ]);
    assert!(!pending_err.status.success());
    assert!(String::from_utf8_lossy(&pending_err.stderr).contains("no completed deployment"));

    let stated = mechcore_document::opening::stated(pending_yaml.as_bytes())
        .unwrap()
        .unwrap();
    let zero_unit = ["crawler", "fang", "marksman"]
        .into_iter()
        .find(|name| {
            !stated.turns[0].state.blue.unlocked_units.iter().any(|id| {
                mechcore_document::catalog::unit_type_from_id(*id)
                    .unwrap()
                    .0
                    == *name
            })
        })
        .unwrap();

    // Ending on round-2 actions exports rounds 1 and 2 identically to a trailing round-3 checkpoint.
    let report = ok_json(&[
        "convert".as_ref(),
        match_path.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        page.as_os_str(),
    ]);
    assert_eq!(report["schema"], "mechcore.convert-html-result");
    assert_eq!(report["from"], "match");
    assert_eq!(report["to"], "html");
    assert_eq!(report["rounds"], 2);
    assert_eq!(report["seed_source"], "match");
    let rounds_value = embedded_timeline(&page);
    let rounds = rounds_value.as_array().unwrap();

    let single_page = dir.path().join("round-1.html");
    let single = ok_json(&[
        "convert".as_ref(),
        match_path.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        single_page.as_os_str(),
        "--round".as_ref(),
        "1".as_ref(),
    ]);
    assert!(single.get("rounds").is_none());
    assert_eq!(embedded_timeline(&single_page)["round"], 1);
    assert_round_timelines_match_state(rounds, &pending_yaml, zero_unit);
    assert_eq!(
        report["ticks"].as_u64().unwrap(),
        rounds
            .iter()
            .map(|r| r["ticks"].as_u64().unwrap())
            .sum::<u64>()
    );
    assert_conceded_and_seed_refusals(dir.path(), &match_path, &page, &rounds_value);
}

fn assert_conceded_and_seed_refusals(
    dir: &Path,
    match_path: &Path,
    page: &Path,
    rounds_value: &Value,
) {
    // Ending on a trailing round-3 opening state still exports completed rounds 1 and 2.
    let three_rounds = fs::read_to_string(dir.join("three_rounds.yaml")).unwrap();
    let r3_action = three_rounds.rfind("---\nkind: action").unwrap();
    let trailing_path = dir.join("trailing_state.yaml");
    fs::write(&trailing_path, &three_rounds[..r3_action]).unwrap();
    let trailing_report = ok_json(&[
        "convert".as_ref(),
        trailing_path.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        page.as_os_str(),
        "--force".as_ref(),
    ]);
    assert_eq!(trailing_report["rounds"], 2);
    assert_eq!(&embedded_timeline(page), rounds_value);

    // Conceding on round 3 keeps completed rounds 1 and 2 and omits the conceded round.
    let mut conceded =
        mechcore_document::r#match::read(&fs::read(dir.join("three_rounds.yaml")).unwrap())
            .unwrap()
            .unwrap();
    let r3 = &mut conceded.turns[2];
    r3.actions.blue = vec![mechcore_document::r#match::Action::Concede];
    r3.actions.red.clear();
    let conceded_path = dir.join("conceded.yaml");
    fs::write(
        &conceded_path,
        mechcore_document::r#match::canonical_yaml(&conceded).unwrap(),
    )
    .unwrap();
    let conc_report = ok_json(&[
        "convert".as_ref(),
        conceded_path.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        page.as_os_str(),
        "--force".as_ref(),
    ]);
    assert_eq!(conc_report["rounds"], 2);
    assert_eq!(&embedded_timeline(page), rounds_value);

    for seed_args in [
        vec![
            "play".as_ref(),
            match_path.as_os_str(),
            "--seed".as_ref(),
            "1".as_ref(),
            "--no-open".as_ref(),
        ],
        vec![
            "convert".as_ref(),
            match_path.as_os_str(),
            "--to".as_ref(),
            "html".as_ref(),
            page.as_os_str(),
            "--force".as_ref(),
            "--seed".as_ref(),
            "1".as_ref(),
        ],
    ] {
        assert_eq!(mechcore(&seed_args).status.code(), Some(2));
    }
}

#[test]
fn convert_to_html_writes_self_contained_pages_for_layout_fight_and_mcfr() {
    let directory = tempfile::tempdir().unwrap();
    let page = directory.path().join("six.html");
    let layout = fixture();
    let report = ok_json(&[
        "convert".as_ref(),
        layout.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        page.as_os_str(),
        "--seed".as_ref(),
        "7".as_ref(),
    ]);
    assert_eq!(report["schema"], "mechcore.convert-html-result");
    assert_eq!(report["from"], "layout");
    assert_eq!(report["to"], "html");
    assert_eq!(report["backend"], "simulator");
    assert_eq!(report["seed"], 7);
    assert_eq!(report["seed_source"], "external");
    assert_eq!(report["output"], page.to_str().unwrap());
    assert_offline_page(&page, report["ticks"].as_u64().unwrap());
    for core in embedded_timeline(&page)["cores"].as_array().unwrap() {
        assert_eq!(core["begin"], 1);
        assert_eq!(core["maximum"], 1);
    }
    let scene = embedded_timeline(&page);
    for team in 0..2 {
        let sum: i64 = scene["score_sources"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["team"].as_u64() == Some(team))
            .map(|s| s["score"].as_i64().unwrap())
            .sum();
        assert_eq!(
            sum,
            scene["cores"][usize::try_from(1 - team).unwrap()]["damage"]
                .as_i64()
                .unwrap()
        );
    }

    let fight = directory.path().join("fight.yaml");
    ok_json(&[
        "convert".as_ref(),
        layout.as_os_str(),
        "--to".as_ref(),
        "fight".as_ref(),
        fight.as_os_str(),
    ]);
    let from_fight = directory.path().join("fight.html");
    let fight_report = ok_json(&[
        "convert".as_ref(),
        fight.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        from_fight.as_os_str(),
    ]);
    assert_eq!(fight_report["from"], "fight");
    assert_eq!(fight_report["seed_source"], "layout");
    let ticks = fight_report["ticks"].as_u64().unwrap();
    assert_offline_page(&from_fight, ticks);
    let fight_timeline = embedded_timeline(&from_fight);
    for core in fight_timeline["cores"].as_array().unwrap() {
        assert_eq!(core["begin"], 1);
        assert_eq!(core["maximum"], 1);
    }

    let recording = directory.path().join("fight.mcfr");
    ok_json(&[
        "convert".as_ref(),
        fight.as_os_str(),
        "--to".as_ref(),
        "mcfr".as_ref(),
        recording.as_os_str(),
    ]);
    let from_mcfr = directory.path().join("mcfr.html");
    let mcfr_report = ok_json(&[
        "convert".as_ref(),
        recording.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        from_mcfr.as_os_str(),
    ]);
    assert_eq!(mcfr_report["from"], "mcfr");
    assert_eq!(mcfr_report["ticks"].as_u64().unwrap(), ticks);
    assert!(mcfr_report.get("seed").is_none());
    assert_offline_page(&from_mcfr, ticks);
    let mut mcfr_timeline = embedded_timeline(&from_mcfr);
    for core in mcfr_timeline["cores"].as_array_mut().unwrap() {
        assert!(core["begin"].is_null());
        assert!(core["maximum"].is_null());
        core["begin"] = Value::from(1);
        core["maximum"] = Value::from(1);
    }
    assert_eq!(
        mcfr_timeline, fight_timeline,
        "a fight and the recording of it lay out the same timeline aside from fight's core=1"
    );
}

#[test]
fn live_play_serves_single_fight_over_http_and_reuses_disk_cache() {
    let directory = tempfile::tempdir().unwrap();
    let cache_dir = directory.path().join("play-cache");
    let layout = fixture();

    let server = LiveServer::spawn(
        &[
            "play".as_ref(),
            layout.as_os_str(),
            "--seed".as_ref(),
            "7".as_ref(),
            "--no-open".as_ref(),
        ],
        &cache_dir,
    );
    assert_eq!(server.report["schema"], "mechcore.play-result");
    assert_eq!(server.report["kind"], "layout");
    assert_eq!(server.report["producer"], "simulator");
    assert_eq!(server.report["rounds"], 1);
    assert_eq!(server.report["seed"], 7);
    assert_eq!(server.report["seed_source"], "external");
    assert_eq!(server.report["cached"], false);
    assert_eq!(server.report["opened"], false);
    let ticks = server.report["ticks"].as_u64().unwrap();

    let (status, headers, html_bytes) = server.get("/");
    assert_eq!(status, 200);
    assert!(headers.contains("text/html"));
    let html = String::from_utf8(html_bytes).unwrap();
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains(r#""live":true"#));
    assert!(!html.contains("{{"));

    let (status, _, status_bytes) = server.get("/api/status");
    assert_eq!(status, 200);
    let status_json: Value = serde_json::from_slice(&status_bytes).unwrap();
    assert_eq!(status_json["rounds"][0]["ready"], true);
    assert_eq!(status_json["rounds"][0]["failed"], false);

    let (status, _, round_bytes) = server.get("/api/round/0");
    assert_eq!(status, 200);
    let round_json: Value = serde_json::from_slice(&round_bytes).unwrap();
    assert_eq!(round_json["schema"], "mechcore.timeline");
    assert_eq!(round_json["ticks"].as_u64().unwrap(), ticks);
    assert_eq!(round_json["cores"][0]["begin"], 1);

    let (missing, _, _) = server.get("/api/round/1");
    assert_eq!(missing, 404);

    let exit = server.terminate();
    assert!(exit.success(), "server terminated with {exit}");

    // Second run with the same MECHCORE_PLAY_CACHE hits the persisted entry.
    let cached = LiveServer::spawn(
        &[
            "play".as_ref(),
            layout.as_os_str(),
            "--seed".as_ref(),
            "7".as_ref(),
            "--no-open".as_ref(),
        ],
        &cache_dir,
    );
    assert_eq!(cached.report["cached"], true);
    assert_eq!(cached.report["seed"], 7);
    assert_eq!(cached.report["seed_source"], "external");
    assert_eq!(cached.report["ticks"].as_u64().unwrap(), ticks);
    let (status, _, cached_round_bytes) = cached.get("/api/round/0");
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&cached_round_bytes).unwrap(),
        round_json
    );
    assert!(cached.terminate().success());

    // `--no-cache` bypasses the disk cache even when entries exist.
    let uncached = LiveServer::spawn(
        &[
            "play".as_ref(),
            layout.as_os_str(),
            "--seed".as_ref(),
            "7".as_ref(),
            "--no-open".as_ref(),
            "--no-cache".as_ref(),
        ],
        &cache_dir,
    );
    assert_eq!(uncached.report["cached"], false);
    assert!(uncached.terminate().success());
}

#[test]
fn live_play_keeps_same_round_recording_caches_separate() {
    let directory = tempfile::tempdir().unwrap();
    let cache_dir = directory.path().join("play-cache");
    let other_layout = directory.path().join("rhino.yaml");
    fs::write(
        &other_layout,
        fs::read_to_string(fixture()).unwrap().replace(
            "name: marksman, index: 0, position: {x: 0, y: -50}",
            "name: rhino, index: 0, position: {x: 5, y: -55}",
        ),
    )
    .unwrap();
    let mut timelines = Vec::new();
    for (index, layout) in [fixture(), other_layout].iter().enumerate() {
        let recording = directory.path().join(format!("fight-{index}.mcfr"));
        ok_json(&[
            "convert".as_ref(),
            layout.as_os_str(),
            "--to".as_ref(),
            "mcfr".as_ref(),
            recording.as_os_str(),
            "--seed".as_ref(),
            "7".as_ref(),
        ]);
        let page = directory.path().join(format!("fight-{index}.html"));
        ok_json(&[
            "convert".as_ref(),
            recording.as_os_str(),
            "--to".as_ref(),
            "html".as_ref(),
            page.as_os_str(),
        ]);
        let expected = embedded_timeline(&page);
        assert_eq!(expected["round"], 1);
        for cached in [false, true] {
            let server = LiveServer::spawn(
                &["play".as_ref(), recording.as_os_str(), "--no-open".as_ref()],
                &cache_dir,
            );
            let (status, _, body) = server.get("/api/round/0");
            assert_eq!(status, 200);
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
            assert_eq!(server.report["cached"], cached);
            assert!(server.terminate().success());
        }
        timelines.push(expected);
    }
    assert_ne!(timelines[0], timelines[1]);
}

#[test]
fn live_play_streams_multiround_match_and_grbr_on_demand() {
    let directory = tempfile::tempdir().unwrap();
    let cache_dir = directory.path().join("play-cache");
    let (match_path, grbr_path) = create_two_round_match(directory.path());

    let grbr_server = LiveServer::spawn(
        &["play".as_ref(), grbr_path.as_os_str(), "--no-open".as_ref()],
        &cache_dir,
    );
    assert_eq!(grbr_server.report["kind"], "grbr");
    assert_eq!(grbr_server.report["rounds"], 2);
    assert_eq!(grbr_server.report["seed_source"], "match");
    assert_eq!(grbr_server.report["cached"], false);

    let (status, _, html_bytes) = grbr_server.get("/");
    assert_eq!(status, 200);
    let html = String::from_utf8(html_bytes).unwrap();
    assert!(html.contains(r#""live":true"#));
    assert!(html.contains(r#""index":1,"round":2"#));

    let (status, _, round1_bytes) = grbr_server.get("/api/round/1");
    assert_eq!(status, 200);
    let round1_json: Value = serde_json::from_slice(&round1_bytes).unwrap();
    assert_eq!(round1_json["round"], 2);
    assert!(!round1_json["cores"][0]["begin"].is_null());

    let (status, _, status_bytes) = grbr_server.get("/api/status");
    assert_eq!(status, 200);
    let status_json: Value = serde_json::from_slice(&status_bytes).unwrap();
    assert_eq!(status_json["rounds"][0]["ready"], true);
    assert_eq!(status_json["rounds"][1]["ready"], true);
    assert!(grbr_server.terminate().success());

    let match_server = LiveServer::spawn(
        &[
            "play".as_ref(),
            match_path.as_os_str(),
            "--no-open".as_ref(),
        ],
        &cache_dir,
    );
    assert_eq!(match_server.report["kind"], "match");
    assert_eq!(match_server.report["rounds"], 2);
    assert_eq!(match_server.report["cached"], false);
    let (status, _, match_round1_bytes) = match_server.get("/api/round/1");
    assert_eq!(status, 200);
    let match_round1: Value = serde_json::from_slice(&match_round1_bytes).unwrap();
    assert_eq!(match_round1["round"], 2);
    assert!(match_server.terminate().success());

    let match_cached = LiveServer::spawn(
        &[
            "play".as_ref(),
            match_path.as_os_str(),
            "--no-open".as_ref(),
        ],
        &cache_dir,
    );
    assert_eq!(match_cached.report["cached"], true);
    assert!(match_cached.terminate().success());
}

#[test]
fn play_refuses_invalid_inputs_seeds_and_legacy_page_argument() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("state.yaml");
    fs::write(&state, "kind: state\n").unwrap();
    let output = mechcore(&["play".as_ref(), state.as_os_str()]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("play does not take a state file"));

    let layout = fixture();
    let html_page = directory.path().join("out.html");
    ok_json(&[
        "convert".as_ref(),
        layout.as_os_str(),
        "--to".as_ref(),
        "html".as_ref(),
        html_page.as_os_str(),
    ]);
    let refused_html = mechcore(&["play".as_ref(), html_page.as_os_str()]);
    assert!(!refused_html.status.success());
    assert!(
        String::from_utf8_lossy(&refused_html.stderr).contains("play does not take a html file")
    );

    let mcfr = directory.path().join("fight.mcfr");
    ok_json(&[
        "convert".as_ref(),
        layout.as_os_str(),
        "--to".as_ref(),
        "mcfr".as_ref(),
        mcfr.as_os_str(),
    ]);
    let refused_seed = mechcore(&[
        "play".as_ref(),
        mcfr.as_os_str(),
        "--seed".as_ref(),
        "3".as_ref(),
    ]);
    assert!(!refused_seed.status.success());
    assert!(String::from_utf8_lossy(&refused_seed.stderr).contains("--seed belongs to a layout"));

    let legacy_page = mechcore(&[
        "play".as_ref(),
        layout.as_os_str(),
        html_page.as_os_str(),
        "--no-open".as_ref(),
    ]);
    assert_eq!(legacy_page.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&legacy_page.stderr);
    assert!(stderr.contains("convert"));
    assert!(stderr.contains("--to html"));
}
