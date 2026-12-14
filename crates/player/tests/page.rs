//! The demo scene, fought by the simulator and laid out for the page: what
//! the page reads back must be what the recording holds.

use std::{collections::BTreeMap, path::PathBuf, sync::OnceLock};

use mechcore_mcfr::{MemoryRecording, ObjectKind, ObjectRef, Recording, ShieldSourceKind};
use mechcore_player::{Step, Timeline, TimelineEventPayload, Track, UndergroundTransitionKind};
use mechcore_simulation::{Record, simulate_layout};

#[test]
fn opening_footprints_follow_formation_ids_across_seats_rotations_and_flanks() {
    let timeline = simulated_timeline(
        br"
kind: layout
seed: 7
round: 5
blue:
  units:
  - {name: fang, index: 0, position: {x: 0, y: -65}, rotated: true}
red:
  units:
  - {name: fang, index: 0, position: {x: -320, y: 195}}
  - {name: fang, index: 1, position: {x: -325, y: 50}, rotated: true}
",
        false,
    );
    assert_eq!(timeline.opening.formations.len(), 3);
    let bounds: BTreeMap<u64, _> = timeline
        .opening
        .formations
        .iter()
        .filter_map(|f| f.formation_id.map(|id| (id, f.stance)))
        .collect();
    assert_eq!(bounds.len(), 3);
    let mut members = [0; 3];
    for u in &timeline.units {
        let b = bounds[&u.formation.unwrap()];
        match (u.original_team, b.x, b.z, b.width, b.depth, b.facing) {
            (0, 0, -6500, 2000, 5000, 0) => members[0] += 1,
            (1, 32000, -19500, 2000, 5000, 2700) => members[1] += 1,
            (1, 32500, -5000, 5000, 2000, 2700) => members[2] += 1,
            other => panic!("unexpected formation {other:?}"),
        }
    }
    assert_eq!(members, [18, 18, 18]);
}

#[test]
fn created_units_keep_their_creation_cues_separate_from_first_visibility() {
    let document = br"
kind: layout
seed: 4242
round: 1
blue:
  units:
  - {name: fortress, index: 0, position: {x: 0, y: -160}}
  battle_skills:
  - {name: underground_threat, positions: [{x: 0, y: 40}]}
red:
  units:
  - {name: fortress, index: 0, position: {x: 0, y: -160}}
";
    let recording = mechcore_simulation::simulate_document(document, Record::Memory, None)
        .unwrap()
        .recording
        .unwrap();
    let timeline = mechcore_player::timeline(&recording, None).unwrap();
    let mut expected = Vec::new();
    for tick in 1..=recording.terminal_tick() {
        for event in &recording.events(tick).unwrap().events {
            if matches!(
                event.payload,
                mechcore_mcfr::EventPayload::UnitCreated { .. }
            ) {
                expected.push((tick, event.subject.unwrap().id));
            }
        }
    }
    let actual: Vec<_> = timeline
        .events
        .iter()
        .filter_map(|event| match event.payload {
            TimelineEventPayload::UnitCreated { .. } => {
                Some((event.tick, event.subject.unwrap().id))
            }
            _ => None,
        })
        .collect();
    assert_ne!(expected.as_slice(), []);
    assert_eq!(actual, expected);
    assert!(actual.iter().any(|(created, id)| {
        timeline.units.iter().any(|unit| {
            unit.id == *id && unit.spans.first().is_some_and(|span| span.from > *created)
        })
    }));
}

#[test]
fn officer_cards_keep_side_and_duplicates_with_native_effect_text() {
    let document = br"
kind: layout
seed: 7
round: 1
blue:
  officers: [supply_enhancement, supply_enhancement]
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -40}}
red:
  officers: [advanced_defensive_tactics]
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -40}}
";
    let recording = mechcore_simulation::simulate_document(document, Record::Memory, None)
        .unwrap()
        .recording
        .unwrap();
    let timeline = mechcore_player::timeline(&recording, None).unwrap();
    let blue = &timeline.cores[0].officers;
    let red = &timeline.cores[1].officers;
    assert_eq!(
        blue.iter().map(|o| o.id).collect::<Vec<_>>(),
        [20007, 20007]
    );
    assert_eq!(blue[0].name, "Supply Enhancement");
    assert!(blue[0].effect.contains("50"));
    assert_eq!(red.len(), 1);
    assert_eq!(red[0].name, "Advanced Defensive Tactics");
    assert!(red[0].effect.contains("30%"));
}

const SIX: [&str; 6] = [
    "marksman",
    "arclight",
    "rhino",
    "crawler",
    "sledgehammer",
    "wasp",
];

#[test]
fn deployment_roster_preserves_loadout_order_and_activation() {
    let layout = mechcore_document::parse_embedded_yaml(
        br"
kind: layout
round: 1
blue:
  techs: {rhino: [whirlwind, armor_enhancement], wasp: [range_enhancement]}
  units:
  - {name: crawler, index: 0, position: {x: -60, y: -80}}
  - {name: crawler, index: 1, position: {x: 60, y: -80}}
  - {name: rhino, index: 2, position: {x: 0, y: -40}}
red:
  units: []
",
    )
    .unwrap();
    let catalog = mechcore_document::CompiledCatalog::embedded().unwrap();
    let loadout = std::collections::BTreeMap::from([(5, vec![3005, 905, 1109, 2505])]);
    let rows = mechcore_player::unit_roster_with(catalog, &layout.blue, &[2, 5], Some(&loadout));
    assert_eq!(
        rows.iter()
            .map(|r| (r.kind.as_str(), r.count))
            .collect::<Vec<_>>(),
        [("crawler", 2), ("marksman", 0), ("rhino", 1), ("wasp", 0)]
    );
    let rhino = rows.iter().find(|r| r.kind == "rhino").unwrap();
    assert_eq!(
        rhino
            .techs
            .iter()
            .map(|tech| (tech.id, tech.active))
            .collect::<Vec<_>>(),
        [(3005, true), (905, false), (1109, true), (2505, false)]
    );
    assert_eq!(
        rows.iter().find(|r| r.kind == "wasp").unwrap().techs.len(),
        1
    );
}

#[test]
fn arsenal_keeps_duplicate_skill_slots_and_individual_inventory_items() {
    use mechcore_document::r#match::{PanelSkill, Release, SideState, SkillTarget};
    let slot = |index, cooldown, used: bool| PanelSkill {
        index,
        id: 900_001,
        cooldown,
        standing: Vec::new(),
        release: used.then_some(Release {
            order: None,
            target: SkillTarget::Unit(0),
        }),
    };
    let mut unit: mechcore_document::r#match::StateUnit =
        serde_json::from_str(r#"{"name": "crawler", "index": 2, "position": {"x": 0, "y": -160}}"#)
            .unwrap();
    unit.equipments = vec![13_030_001];
    let state = SideState {
        battle_skills: vec![slot(3, 2, false), slot(1, 0, true)],
        equipments: vec![13_030_001, 13_030_001],
        units: vec![unit],
        ..SideState::default()
    };
    let panel = mechcore_player::arsenal(&state);
    assert_eq!(panel.skills.len(), 2);
    assert!(panel.skills[0].used);
    assert_eq!(panel.skills[1].cooldown, 2);
    assert_eq!(
        panel
            .equipment
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        [13_030_001, 13_030_001]
    );
}

fn fought() -> &'static (MemoryRecording, Timeline) {
    static FOUGHT: OnceLock<(MemoryRecording, Timeline)> = OnceLock::new();
    FOUGHT.get_or_init(|| {
        let scene = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scenes/six-units.yaml");
        let recording = simulate_layout(scene, Record::Memory, Some(7))
            .unwrap()
            .recording
            .unwrap();
        let timeline = mechcore_player::timeline(&recording, None).unwrap();
        (recording, timeline)
    })
}

#[test]
fn core_damage_comes_from_the_opponents_settlement_without_inventing_health() {
    let (recording, timeline) = fought();
    let scores = &recording.settlement().teams;
    assert_ne!(scores[0].score, scores[1].score);
    for (team, core) in timeline.cores.iter().enumerate() {
        assert_eq!(core.damage, scores[1 - team].score);
        assert_eq!(core.begin, None);
        assert_eq!(core.maximum, None);
    }
}

/// A track as the page reads it: through its JSON.
fn read_back(track: &Track) -> Vec<i64> {
    let written = serde_json::to_value(track).unwrap();
    let steps: Vec<Step> = written
        .as_array()
        .unwrap()
        .iter()
        .map(|step| match step {
            serde_json::Value::String(run) => Step::Hold(run.parse().unwrap()),
            number => Step::Change(number.as_i64().unwrap()),
        })
        .collect();
    Track::from_steps(&steps).values().to_vec()
}

fn centimetres(raw: i64) -> i64 {
    i64::try_from((i128::from(raw) * 100 + (1 << 31)) >> 32).unwrap()
}

#[test]
fn every_unit_reads_back_tick_for_tick() {
    let (recording, timeline) = fought();
    let units: BTreeMap<u64, _> = timeline.units.iter().map(|unit| (unit.id, unit)).collect();
    let tracks: BTreeMap<u64, Vec<_>> = units
        .iter()
        .map(|(&id, unit)| {
            let span_tracks = unit
                .spans
                .iter()
                .map(|span| {
                    let ticks = usize::try_from(span.to - span.from + 1).unwrap();
                    let x = read_back(&span.x);
                    let z = read_back(&span.z);
                    let life = read_back(&span.life);
                    assert_eq!(x.len(), ticks, "unit {} span {}", unit.id, span.from);
                    (span.from, span.to, x, z, life)
                })
                .collect();
            (id, span_tracks)
        })
        .collect();
    for tick in 1..=recording.terminal_tick() {
        for state in &recording.state(tick).unwrap().live_units {
            let unit = units[&state.unit_id];
            let (from, _, x, z, life) = tracks[&state.unit_id]
                .iter()
                .find(|(from, to, ..)| *from <= tick && tick <= *to)
                .expect("live unit present in a span");
            let at = usize::try_from(tick - from).unwrap();
            assert_eq!(
                x[at],
                centimetres(state.position.x),
                "unit {} x at {tick}",
                unit.id
            );
            assert_eq!(
                z[at],
                centimetres(state.position.z),
                "unit {} z at {tick}",
                unit.id
            );
            assert_eq!(life[at], i64::from(state.life.current));
        }
    }
}

#[test]
fn the_scene_holds_six_kinds_a_side_and_the_map_and_constructions() {
    let (_, timeline) = fought();
    for team in [0, 1] {
        for kind in SIX {
            assert!(
                timeline
                    .units
                    .iter()
                    .any(|unit| unit.original_team == team && unit.kind == kind),
                "team {team} has no {kind}"
            );
        }
        let mut buildings: BTreeMap<&str, usize> = BTreeMap::new();
        for building in timeline.buildings.iter().filter(|b| b.team == team) {
            *buildings.entry(building.kind.as_str()).or_default() += 1;
        }
        assert_eq!(
            buildings,
            BTreeMap::from([
                ("anti_armor_turret", 1),
                ("defensive_wall", 5),
                ("energy_tower", 1),
                ("rapid_fire_turret", 1),
                ("research_center", 1),
            ]),
            "team {team}"
        );
        assert!(timeline.shields.iter().any(|shield| shield.team == team
            && shield.source == ShieldSourceKind::Contraption));
    }
    assert!(
        timeline
            .units
            .iter()
            .filter(|unit| unit.kind == "wasp")
            .all(|unit| unit.air)
    );
}

#[test]
fn every_shot_and_blow_names_who_dealt_it() {
    let (_, timeline) = fought();
    let kind_of: BTreeMap<ObjectRef, &str> = timeline
        .units
        .iter()
        .map(|unit| {
            (
                ObjectRef::new(ObjectKind::Unit, unit.id),
                unit.kind.as_str(),
            )
        })
        .chain(timeline.buildings.iter().map(|building| {
            (
                ObjectRef::new(ObjectKind::Building, building.id),
                building.kind.as_str(),
            )
        }))
        .collect();
    let mut fired = BTreeMap::new();
    let mut struck = BTreeMap::new();
    for event in &timeline.events {
        match event.payload {
            TimelineEventPayload::ProjectileReleased { .. } => {
                let p = event.subject.expect("a shot names its projectile").id;
                let by = event.source.expect("a shot has a source");
                fired.insert(p, kind_of[&by]);
            }
            TimelineEventPayload::Damage { .. } if event.subject.is_none() => {
                if let Some(by) = event.source
                    && let Some(&kind) = kind_of.get(&by)
                {
                    *struck.entry(kind).or_insert(0) += 1;
                }
            }
            _ => {}
        }
    }
    for projectile in &timeline.projectiles {
        assert!(
            fired.contains_key(&projectile.id),
            "projectile {} has no shot",
            projectile.id
        );
    }
    for kind in ["marksman", "arclight", "sledgehammer", "wasp"] {
        assert!(fired.values().any(|&by| by == kind), "no {kind} fired");
    }
    for kind in ["rhino", "crawler"] {
        assert!(struck.contains_key(kind), "no {kind} struck");
    }
}

#[test]
fn the_page_carries_the_timeline_whole() {
    let (_, timeline) = fought();
    let page = mechcore_player::page(timeline, "six <units>").unwrap();
    assert!(page.starts_with("<!doctype html>"));
    assert!(page.contains("<title>six &lt;units&gt; · mechcore player</title>"));
    for placeholder in ["{{", "/*{{"] {
        assert!(
            !page.contains(placeholder),
            "{placeholder} left in the page"
        );
    }
    let open = r#"<script id="timeline" type="application/json">"#;
    let start = page.find(open).unwrap() + open.len();
    let end = start + page[start..].find("</script>").unwrap();
    let embedded: serde_json::Value = serde_json::from_str(&page[start..end]).unwrap();
    assert_eq!(embedded, serde_json::to_value(timeline).unwrap());
    assert_eq!(embedded["schema"], mechcore_player::SCHEMA);
}

/// Each side's three deployment regions, in the world's frame: blue's own
/// half below the centre line and its flanks beside red's, red's turned half
/// a turn; the field frames all six.
#[test]
fn the_timeline_carries_each_sides_deployment_regions() {
    let (_, timeline) = fought();
    let rects: Vec<_> = timeline
        .regions
        .iter()
        .map(|r| (r.team, r.flank, r.x0, r.z0, r.x1, r.z1))
        .collect();
    assert_eq!(
        rects,
        [
            (0, false, -30_000, -31_000, 30_000, -1_000),
            (0, true, -36_000, 1_000, -30_000, 31_000),
            (0, true, 30_000, 1_000, 36_000, 31_000),
            (1, false, -30_000, 1_000, 30_000, 31_000),
            (1, true, 30_000, -31_000, 36_000, -1_000),
            (1, true, -36_000, -31_000, -30_000, -1_000),
        ]
    );
    assert!(timeline.field.half_width >= 36_000);
    assert!(timeline.field.half_depth >= 31_000);
}

/// A recording's poses ride on the units they pose: each unit's base layer
/// clip, numbered in the clip table, and its normalized time in thousandths,
/// a tick with no pose holding -1.
#[test]
fn a_unit_carries_its_recorded_pose() {
    use mechcore_mcfr::{ObjectKind, ObjectRef, PoseClip, UnitPose};
    let (recording, _) = fought();
    let pose = |tick: u32, layer: u8, clip: &str, time: f32| {
        (
            tick,
            UnitPose {
                unit: ObjectRef::new(ObjectKind::Unit, 1),
                layer,
                layer_name: if layer == 0 {
                    "Base Layer"
                } else {
                    "AttackMove"
                }
                .into(),
                layer_weight: 1.0,
                state: 0,
                state_name: 0,
                normalized_time: time,
                state_length: 1.0,
                state_speed: 1.0,
                next_state: None,
                clips: vec![PoseClip {
                    name: clip.into(),
                    weight: 1.0,
                }],
                animator_speed: 1.0,
            },
        )
    };
    let rows = [
        pose(1, 0, "Longbow_BattleIdle", 0.0),
        pose(1, 1, "Longbow_Walk", 0.5),
        pose(2, 0, "Longbow_BattleIdle", 0.033),
        pose(3, 0, "Longbow_Walk", 1.25),
    ];
    let timeline = mechcore_player::timeline(recording, Some(&rows)).unwrap();
    assert_eq!(timeline.clips, ["Longbow_BattleIdle", "Longbow_Walk"]);
    let unit = timeline.units.iter().find(|unit| unit.id == 1).unwrap();
    let pose = unit.spans[0].pose.as_ref().unwrap();
    assert_eq!(&read_back(&pose.clip)[..4], [0, 0, 1, -1]);
    assert_eq!(&read_back(&pose.time)[..4], [0, 33, 1250, 0]);
    // A unit no row poses still carries the track, at -1 throughout.
    let other = timeline.units.iter().find(|unit| unit.id == 2).unwrap();
    assert!(
        read_back(&other.spans[0].pose.as_ref().unwrap().clip)
            .iter()
            .all(|&clip| clip == -1)
    );
}

/// Oil ignites while another patch is cut by a standing shield. Shapes must
/// survive timeline compression exactly, including their first/last tick.
#[test]
fn terrain_shapes_read_back_tick_for_tick() {
    let layout = br"
kind: layout
seed: 4242
round: 2
blue:
  units:
  - {name: marksman, index: 0, position: {x: -20, y: -150}}
  - {name: marksman, index: 1, position: {x: 20, y: -150}}
  battle_skills:
  - {name: shield_airdrop, standing: {position: {x: -80, y: 0}}}
  - {name: sticky_oil_bomb, positions: [{x: -60, y: -40}, {x: 60, y: -40}]}
  - {name: incendiary_bomb, positions: [{x: 60, y: -160}, {x: 60, y: -40}]}
red:
  units:
  - {name: sledgehammer, index: 0, position: {x: 5, y: -60}}
  - {name: crawler, index: 1, position: {x: 5, y: -110}}
";
    let recording = mechcore_simulation::simulate_document(layout, Record::Memory, None)
        .unwrap()
        .recording
        .unwrap();
    let timeline = mechcore_player::timeline(&recording, None).unwrap();
    let mut kinds = std::collections::BTreeSet::new();
    let mut saw_grid = false;
    for tick in 1..=recording.terminal_tick() {
        let state = recording.state(tick).unwrap();
        let expected = &state.terrains;
        let actual: BTreeMap<_, _> = timeline
            .terrains
            .iter()
            .filter_map(|t| {
                t.frames
                    .iter()
                    .find(|f| f.from <= tick && tick <= f.to)
                    .map(|f| (t.id, &f.shape))
            })
            .collect();
        assert_eq!(actual.len(), expected.len(), "terrain count at {tick}");
        for state in expected {
            let shape = actual[&state.terrain_id];
            assert_eq!(shape.kind, state.terrain_type);
            assert_eq!(shape.x, centimetres(state.position.x));
            assert_eq!(shape.z, centimetres(state.position.z));
            assert_eq!(shape.radius, centimetres(state.radius));
            assert_eq!(shape.grid.is_some(), state.grid.is_some());
            if let Some(grid) = &state.grid {
                let drawn = shape.grid.as_ref().unwrap();
                assert_eq!(drawn.x, centimetres(grid.origin_x));
                assert_eq!(drawn.z, centimetres(grid.origin_y));
                assert_eq!((drawn.width, drawn.height), (grid.size_y, grid.size_x));
                for (x, column) in grid.rows.iter().enumerate() {
                    for (z, row) in drawn.rows.iter().enumerate() {
                        assert_eq!((row >> x) & 1, (column >> z) & 1);
                    }
                }
                saw_grid = true;
            }
            kinds.insert(serde_json::to_string(&shape.kind).unwrap());
        }
    }
    assert!(kinds.contains("\"oil\""));
    assert!(kinds.contains("\"fire\""));
    assert!(saw_grid, "the scene must exercise a shield-cut mask");
    assert!(
        timeline
            .terrains
            .iter()
            .any(|t| t.frames.iter().any(|f| f.to > f.from))
    );
}

fn embedded_json(html: &str, id: &str) -> serde_json::Value {
    let marker = format!("<script id=\"{id}\" type=\"application/json\">");
    let start = html.find(&marker).unwrap() + marker.len();
    let end = html[start..].find("</script>").unwrap() + start;
    let raw = html[start..end].replace("<\\/", "</");
    serde_json::from_str(&raw).unwrap()
}

fn simulated_timeline(document: &[u8], with_arsenals: bool) -> Timeline {
    let recording = mechcore_simulation::simulate_document(document, Record::Memory, None)
        .unwrap()
        .recording
        .unwrap();
    let mut timeline = mechcore_player::timeline(&recording, None).unwrap();
    let catalog = mechcore_document::CompiledCatalog::embedded().unwrap();
    let layout = mechcore_document::parse_embedded_yaml(document).unwrap();
    timeline.rosters = [
        mechcore_player::unit_roster_with(catalog, &layout.blue, &[], None),
        mechcore_player::unit_roster_with(catalog, &layout.red, &[], None),
    ];
    if with_arsenals {
        timeline.arsenals = [
            mechcore_player::released_arsenal_with(catalog, &layout.blue),
            mechcore_player::released_arsenal_with(catalog, &layout.red),
        ];
    }
    timeline
}

#[test]
fn live_page_embeds_only_initial_round_and_collects_all_round_assets() {
    use mechcore_player::LiveRoundMeta;
    let t1 = simulated_timeline(
        br"
kind: layout
seed: 101
round: 1
blue:
  units:
  - {name: crawler, index: 0, position: {x: 5, y: -60}}
red:
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -60}}
",
        false,
    );
    let t2 = simulated_timeline(
        br"
kind: layout
seed: 202
round: 2
blue:
  units:
  - {name: wasp, index: 0, position: {x: 5, y: -80}}
  battle_skills:
  - {name: sticky_oil_bomb, positions: [{x: -60, y: -40}, {x: 60, y: -40}]}
red:
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -60}}
",
        true,
    );

    let meta = [
        LiveRoundMeta { index: 0, round: 1 },
        LiveRoundMeta { index: 1, round: 2 },
    ];
    let later_rosters: Vec<_> = t2.rosters.iter().flatten().cloned().collect();
    let html =
        mechcore_player::live_page(&t1, &meta, &later_rosters, &t2.arsenals, "live test").unwrap();

    let payload = embedded_json(&html, "timeline");
    assert_eq!(payload["live"], true);
    assert_eq!(payload["rounds"].as_array().unwrap().len(), 2);
    assert_eq!(payload["rounds"][0]["index"], 0);
    assert_eq!(payload["rounds"][0]["round"], 1);
    assert_eq!(payload["rounds"][1]["index"], 1);
    assert_eq!(payload["rounds"][1]["round"], 2);
    assert_eq!(payload["initial"]["round"], 1);
    assert!(
        !payload["initial"]["rosters"].to_string().contains("wasp"),
        "later round timelines must be fetched on demand rather than embedded"
    );

    let rosters = embedded_json(&html, "roster-assets");
    assert!(rosters["units"]["crawler"].is_object());
    assert!(rosters["units"]["wasp"].is_object());
    let arsenals = embedded_json(&html, "arsenal-assets");
    assert!(
        arsenals["skills"]
            .as_object()
            .is_some_and(|m| !m.is_empty()),
        "arsenal assets from later rounds must be embedded up front"
    );

    let all_rosters: Vec<_> = t1
        .rosters
        .iter()
        .flatten()
        .chain(later_rosters.iter())
        .cloned()
        .collect();
    let all_arsenals: Vec<_> = t1
        .arsenals
        .iter()
        .chain(t2.arsenals.iter())
        .cloned()
        .collect();
    let first_json = serde_json::to_string(&t1).unwrap();
    let from_json = mechcore_player::live_page_json(
        &first_json,
        &meta,
        &all_rosters,
        &all_arsenals,
        "live test",
    )
    .unwrap();
    assert_eq!(embedded_json(&from_json, "timeline"), payload);
    assert_eq!(embedded_json(&from_json, "roster-assets"), rosters);
    assert_eq!(embedded_json(&from_json, "arsenal-assets"), arsenals);
}

#[test]
fn sandworm_timeline_records_underground_visibility_and_omits_normal_units() {
    let document = br"
kind: layout
seed: 4242
round: 1
blue:
  units:
  - {name: sandworm, index: 0, position: {x: 0, y: -100}}
red:
  units:
  - {name: rhino, index: 0, position: {x: 5, y: -95}}
";
    let recording = mechcore_simulation::simulate_document(document, Record::Memory, None)
        .unwrap()
        .recording
        .unwrap();
    let timeline = mechcore_player::timeline(&recording, None).unwrap();
    let sandworm = timeline
        .units
        .iter()
        .find(|unit| unit.kind == "sandworm")
        .expect("sandworm in timeline");
    let rhino = timeline
        .units
        .iter()
        .find(|unit| unit.kind == "rhino")
        .expect("rhino in timeline");
    assert!(rhino.spans[0].visibility.is_none());
    assert!(rhino.underground.is_none());
    assert!(sandworm.underground.is_some());

    let span = &sandworm.spans[0];
    let vis = read_back(
        span.visibility
            .as_ref()
            .expect("sandworm records visibility track"),
    );
    let ticks = usize::try_from(span.to - span.from + 1).unwrap();
    assert_eq!(vis.len(), ticks);
    assert_eq!(vis[0], 0);
    assert!(vis.contains(&3), "sandworm must enter Hide visibility");
    assert_eq!(*vis.last().unwrap(), 0);

    for tick in span.from..=span.to {
        let snapshot = recording.state(tick).unwrap();
        let state = snapshot
            .live_units
            .iter()
            .find(|unit| unit.unit_id == sandworm.id)
            .unwrap();
        let expected = match state.visibility {
            mechcore_mcfr::Visibility::Normal => 0,
            mechcore_mcfr::Visibility::Disappear => 1,
            mechcore_mcfr::Visibility::Stealth => 2,
            mechcore_mcfr::Visibility::Hide => 3,
        };
        let at = usize::try_from(tick - span.from).unwrap();
        assert_eq!(vis[at], expected, "visibility mismatch at tick {tick}");
    }
}

#[test]
fn sandworm_strike_and_replicate_larva_emit_underground_transitions_and_larva_kind() {
    let document = br"
kind: layout
seed: 4242
round: 1
blue:
  techs:
    sandworm: [replicate, strike]
  units:
  - {name: sandworm, index: 0, position: {x: 0, y: -140}}
red:
  units:
  - {name: rhino, index: 0, position: {x: 5, y: -55}}
  - {name: marksman, index: 1, position: {x: 0, y: -150}}
";
    let recording = mechcore_simulation::simulate_document(document, Record::Memory, None)
        .unwrap()
        .recording
        .unwrap();
    let timeline = mechcore_player::timeline(&recording, None).unwrap();

    let sandworm = timeline
        .units
        .iter()
        .find(|unit| unit.kind == "sandworm")
        .expect("sandworm in timeline");
    let ug = sandworm
        .underground
        .as_ref()
        .expect("sandworm emits underground transitions");
    assert!(
        ug.transitions
            .iter()
            .any(|tr| tr.kind == UndergroundTransitionKind::Burrow),
        "expected burrow transition on sandworm"
    );
    assert!(
        ug.transitions
            .iter()
            .any(|tr| tr.kind == UndergroundTransitionKind::Emerge && tr.duration == 15),
        "expected 15-tick Strike emerge on sandworm: {:?}",
        ug.transitions
    );

    let larvas: Vec<_> = timeline
        .units
        .iter()
        .filter(|unit| unit.unit_type == 1001)
        .collect();
    assert!(!larvas.is_empty(), "expected replicated larva units");
    for larva in larvas {
        assert_eq!(larva.kind, "larva");
        assert!(larva.underground.is_some());
    }
}
