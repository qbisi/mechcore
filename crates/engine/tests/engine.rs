#![cfg(feature = "mechabellum-tests")]
//! Integration tests exercising `mechcore-engine`'s public facade API against
//! the Mechabellum `ModPack`.

use std::sync::atomic::AtomicBool;
use std::{path::Path, sync::Arc};

use mechcore_document::r#match::{Action, TurnActions, Winner};
use mechcore_engine::identify;
use mechcore_engine::{
    ActActions, AdvanceOptions, DocumentKind, MatchOptions, MechEngine, timeline::compute_round,
};
use mechcore_simulation::SimulationCatalog;

fn engine() -> MechEngine {
    MechEngine::from_simulation_catalog(Arc::clone(SimulationCatalog::test_mechabellum()))
}

#[test]
fn match_game_advances_opening_and_combat_with_recording_and_timeline() {
    let engine = engine();
    let cancel = AtomicBool::new(false);
    let mut game = engine
        .new_match(Some(42), Some(1001), MatchOptions::default())
        .unwrap();
    assert_eq!(game.round(), 0);
    assert!(!game.over());

    let opening_state = game.standalone_opening().unwrap();
    let opening_ctx = engine.state_context(opening_state).unwrap();
    let blue_offer = &opening_ctx
        .opening_offers(mechcore_engine::Side::Blue)
        .unwrap()[0];
    let red_offer = &opening_ctx
        .opening_offers(mechcore_engine::Side::Red)
        .unwrap()[0];
    let opening_actions = TurnActions {
        blue: vec![Action::ChooseAdvanceTeam {
            index: 0,
            id: blue_offer.team,
            specialist: blue_offer.specialist,
        }],
        red: vec![Action::ChooseAdvanceTeam {
            index: 0,
            id: red_offer.team,
            specialist: red_offer.specialist,
        }],
    };

    // Dry-run state transition on round 0 via StateContext::act.
    let acted = opening_ctx
        .act(
            ActActions {
                blue: Some(&opening_actions.blue),
                red: Some(&opening_actions.red),
            },
            &cancel,
        )
        .unwrap();
    assert!(!acted.either_conceded);

    let r0 = game.advance_round(opening_actions, false, &cancel).unwrap();
    assert_eq!(r0.round, 0);
    assert!(r0.fight.is_none());
    assert!(r0.recording.is_none());
    assert_eq!(game.round(), 1);

    // Round 1: project combat layout, advance with recording capture, and build timeline.
    let r1_state = game.standalone_opening().unwrap();
    let r1_ctx = engine.state_context(r1_state).unwrap();
    let empty_actions = TurnActions::default();
    let (layout, _) = r1_ctx
        .project_layout(&empty_actions, None, &cancel)
        .unwrap()
        .expect("round 1 produces a combat layout");

    let r1 = game.advance_round(empty_actions, true, &cancel).unwrap();
    assert_eq!(r1.round, 1);
    assert!(r1.fight.is_some());
    assert!(r1.recording.is_some());
    let computed = engine
        .timeline_from_layout(&layout, None, mechcore_engine::Parallelism::Serial, &cancel)
        .unwrap();
    let timeline = &computed.timeline;
    assert_eq!(
        timeline.schema_version,
        mechcore_engine::timeline::SCHEMA_VERSION
    );
    assert_eq!(timeline.round, 1);
    assert!(timeline.ticks > 0);
    assert_eq!(timeline.cores[0].seat, mechcore_engine::Side::Blue);
    assert_eq!(timeline.cores[1].seat, mechcore_engine::Side::Red);
    let json = serde_json::to_value(timeline).unwrap();
    assert_eq!(json["schema_version"], 3);
    assert_eq!(json["cores"][0]["seat"], "blue");
    assert_eq!(json["cores"][1]["seat"], "red");
    assert!(json.get("opening").is_none());
    assert!(json.get("rosters").is_none());
    assert!(json.get("arsenals").is_none());
    assert!(json["cores"][0].get("begin").is_none());
    assert!(json["cores"][0].get("officers").is_none());

    // Preparing a match session on an unscoped worker thread must bind the
    // engine's CompiledRules scope internally (no ambient scope required).
    assert_unscoped_match_session_round_ticks(
        &engine,
        &game.canonical_yaml().unwrap(),
        1,
        timeline.ticks,
    );
}

fn assert_unscoped_match_session_round_ticks(
    engine: &MechEngine,
    match_yaml: &str,
    round: i32,
    expected_ticks: u32,
) {
    let worker_engine = engine.clone();
    let bytes = match_yaml.as_bytes().to_vec();
    let session = std::thread::spawn(move || {
        worker_engine.prepare_session(
            DocumentKind::Match,
            Path::new("match.yaml"),
            &bytes,
            None,
            None,
        )
    })
    .join()
    .expect("prepare_session on unscoped thread must not panic")
    .expect("prepare_session should prepare a match document");
    let spec = session
        .specs
        .iter()
        .find(|spec| spec.round == round)
        .expect("match session includes target round");
    let computed = compute_round(spec).unwrap();
    assert_eq!(computed.timeline.ticks, expected_ticks);
}

#[test]
fn prepare_and_compute_layout_session_produces_html_free_timeline() {
    let engine = engine();
    let layout_yaml = br"
kind: layout
seed: 7
round: 1
sides:
  south:
    team: blue
    units:
    - {name: arclight, index: 0, position: {x: 0, y: -40}}
    tactics:
    - {name: missile_strike, positions: [{x: 0, y: 40}]}
  north:
    team: red
    units:
    - {name: fang, index: 0, position: {x: 5, y: -40}}
";
    let kind = identify(layout_yaml).unwrap();
    assert_eq!(kind, DocumentKind::Layout);
    let session = engine
        .prepare_session(kind, Path::new("sandbox.yaml"), layout_yaml, None, None)
        .unwrap();
    assert_eq!(session.specs.len(), 1);
    let computed = compute_round(&session.specs[0]).unwrap();
    assert_eq!(
        computed.timeline.schema_version,
        mechcore_engine::timeline::SCHEMA_VERSION
    );
    assert_eq!(computed.timeline.round, 1);
    assert!(computed.timeline.ticks > 0);
    assert_eq!(computed.timeline.cores[0].seat, mechcore_engine::Side::Blue);
    assert_eq!(computed.timeline.deployments.len(), 1);
    assert_eq!(computed.timeline.deployments[0].key, "missile_strike");
}

#[test]
fn stateless_advance_matches_match_game_across_opening_combat_and_reinforcements() {
    let engine = engine();
    let cancel = AtomicBool::new(false);
    let mut game = engine
        .new_match(Some(99), Some(1001), MatchOptions::default())
        .unwrap();
    let r0_state = game.standalone_opening().unwrap();
    let r0_ctx = engine.state_context(r0_state.clone()).unwrap();
    let blue_offer = &r0_ctx.opening_offers(mechcore_engine::Side::Blue).unwrap()[0];
    let red_offer = &r0_ctx.opening_offers(mechcore_engine::Side::Red).unwrap()[0];
    let r0_actions = TurnActions {
        blue: vec![Action::ChooseAdvanceTeam {
            index: 0,
            id: blue_offer.team,
            specialist: blue_offer.specialist,
        }],
        red: vec![Action::ChooseAdvanceTeam {
            index: 0,
            id: red_offer.team,
            specialist: red_offer.specialist,
        }],
    };

    // Round 0 -> Round 1
    let s0 = engine
        .advance(&r0_state, &r0_actions, AdvanceOptions::default(), &cancel)
        .unwrap();
    game.advance_round(r0_actions, false, &cancel).unwrap();
    let r1_from_game = game.standalone_opening().unwrap();
    let r1_from_stateless = s0.next_state.expect("round 0 opens round 1");
    assert_eq!(r1_from_stateless, r1_from_game);

    // Round 1 -> Round 2 (with recording capture + reinforcement dealing)
    let r1_actions = TurnActions::default();
    let s1 = engine
        .advance(
            &r1_from_stateless,
            &r1_actions,
            AdvanceOptions {
                seed: None,
                capture_recording: true,
            },
            &cancel,
        )
        .unwrap();
    game.advance_round(r1_actions, false, &cancel).unwrap();
    let r2_from_game = game.standalone_opening().unwrap();
    let r2_from_stateless = s1.next_state.expect("round 1 opens round 2");
    assert_eq!(r2_from_stateless, r2_from_game);
    assert!(s1.fight.is_some());
    assert!(s1.recording.is_some());

    // Concession ends the match immediately without combat or next_state.
    let concede = TurnActions {
        blue: vec![Action::Concede],
        red: Vec::new(),
    };
    let s_concede = engine
        .advance(
            &r2_from_stateless,
            &concede,
            AdvanceOptions::default(),
            &cancel,
        )
        .unwrap();
    assert!(s_concede.next_state.is_none());
    assert!(s_concede.fight.is_none());
    let result = s_concede.result.expect("concession produces MatchResult");
    assert_eq!(result.round, 2);
    assert_eq!(result.winner, Winner::Red);
}

#[test]
fn random_strike_timeline_reads_native_mcfr_trigger_tick_and_resolved_cues() {
    let engine = engine();
    let layout_yaml = br"
kind: layout
seed: 4242
round: 1
sides:
  south:
    team: blue
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -180}}
    tactics:
    - {name: orbital_bombardment, positions: [{x: 0, y: 30}]}
  north:
    team: red
    units:
    - {name: fortress, index: 0, position: {x: 0, y: -180}}
";
    let session = engine
        .prepare_session(
            DocumentKind::Layout,
            Path::new("bombardment.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let computed = compute_round(&session.specs[0]).unwrap();
    assert_eq!(computed.warnings, Vec::<String>::new());
    let deployment = computed
        .timeline
        .deployments
        .iter()
        .find(|d| d.key == "orbital_bombardment")
        .expect("orbital_bombardment deployment present");
    let resolved_ticks: Vec<u32> = computed
        .timeline
        .events
        .iter()
        .filter_map(|event| match event.payload {
            mechcore_engine::timeline::TimelineEventPayload::BattleSkillResolved {
                team,
                layout_ordinal,
                ..
            } if team == deployment.team
                && usize::try_from(layout_ordinal).ok() == Some(deployment.ordinal) =>
            {
                Some(event.tick)
            }
            _ => None,
        })
        .collect();
    assert_ne!(resolved_ticks, Vec::<u32>::new());
    assert_eq!(deployment.trigger_tick, resolved_ticks.first().copied());
    assert!(deployment.skill_id.is_some());
}

#[test]
fn sandworm_and_rhino_whirlwind_emit_authoritative_skills_and_attack_cycles() {
    let engine = engine();
    let layout_yaml = br"
kind: layout
seed: 4242
round: 1
sides:
  south:
    team: blue
    techs:
      sandworm: [replicate, strike]
      rhino: [whirlwind]
    units:
    - {name: sandworm, index: 0, position: {x: -40, y: -60}}
    - {name: rhino, index: 1, position: {x: 45, y: -45}}
  north:
    team: red
    units:
    - {name: crawler, index: 0, position: {x: -45, y: -50}}
    - {name: sledgehammer, index: 1, position: {x: 45, y: -50}}
    - {name: fang, index: 2, position: {x: 45, y: -80}}
";
    let session = engine
        .prepare_session(
            DocumentKind::Layout,
            Path::new("melee.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let computed = compute_round(&session.specs[0]).unwrap();
    let tl = &computed.timeline;
    assert_eq!(tl.schema, mechcore_engine::timeline::SCHEMA);
    assert_eq!(tl.game_build, engine.game_build());

    assert_sandworm_and_larva_cycles(tl);
    assert_rhino_whirlwind_cycles(tl);
}

fn assert_sandworm_and_larva_cycles(tl: &mechcore_engine::timeline::Timeline) {
    use mechcore_engine::timeline::{SkillDeliveryKind, SkillRole};

    let sandworm = tl.units.iter().find(|u| u.kind == "sandworm").unwrap();
    assert_eq!(sandworm.skills.len(), 1);
    let main = &sandworm.skills[0];
    assert_eq!(
        (
            main.slot,
            main.slot_id.as_str(),
            main.skill_key.as_str(),
            main.tech_key.as_deref(),
            main.role,
            main.delivery_kind,
            main.melee
        ),
        (
            0,
            "main",
            "main",
            None,
            SkillRole::Main,
            SkillDeliveryKind::Instant,
            true
        )
    );
    assert_eq!(main.weapon_indices, [0]);
    assert!(
        sandworm.attack_cycles.iter().any(|c| {
            c.slot == 0
                && c.impact_tick
                    .is_some_and(|imp| c.start_tick < imp && imp <= c.end_tick)
                && c.interval_ticks > 0
                && c.target.is_some()
        }),
        "expected complete Sandworm melee AttackCycle: {:?}",
        sandworm.attack_cycles
    );

    let larva = tl.units.iter().find(|u| u.kind == "larva").unwrap();
    assert!(matches!(
        larva.origin,
        mechcore_mcfr::UnitOrigin::Produced { .. }
    ));
    assert_eq!(larva.level, 1);
    assert_eq!(larva.skills[0].skill_key, "main");
    assert!(
        tl.events.iter().any(|e| matches!(
            &e.payload,
            mechcore_engine::timeline::TimelineEventPayload::UnitCreated { unit_key, .. }
                if unit_key == "larva"
        )),
        "expected UnitCreated event carrying semantic unit_key == \"larva\""
    );
}

fn assert_rhino_whirlwind_cycles(tl: &mechcore_engine::timeline::Timeline) {
    use mechcore_engine::timeline::{
        SkillDeliveryKind, SkillRole, SkillSlotStatus, SlotSchedulingKind,
    };

    let rhino = tl.units.iter().find(|u| u.kind == "rhino").unwrap();
    assert_eq!(rhino.skills.len(), 2);
    assert_eq!(rhino.skills[0].skill_key, "main");
    assert_eq!(rhino.skills[0].role, SkillRole::Main);
    assert_eq!(rhino.skills[0].weapon_indices, [0, 1]);
    let ww = &rhino.skills[1];
    assert_eq!(
        (
            ww.slot,
            ww.slot_id.as_str(),
            ww.skill_key.as_str(),
            ww.tech_key.as_deref(),
            ww.role,
            ww.delivery_kind,
            ww.scheduling,
            ww.melee
        ),
        (
            1,
            "whirlwind",
            "whirlwind",
            Some("whirlwind"),
            SkillRole::Extra,
            SkillDeliveryKind::Instant,
            SlotSchedulingKind::TransientPreemptive,
            true
        )
    );
    assert_eq!(ww.weapon_indices, Vec::<i32>::new());
    let spin = rhino
        .attack_cycles
        .iter()
        .find(|c| c.slot == 1 && c.impact_tick.is_some())
        .expect("rhino whirlwind cycle");
    assert!(spin.start_tick < spin.impact_tick.unwrap());
    assert!(
        rhino.skill_states.iter().any(|s| {
            s.slot == 0
                && s.status == SkillSlotStatus::Lock
                && s.from <= spin.impact_tick.unwrap()
                && s.to >= spin.start_tick
        }),
        "whirlwind must lock main slot 0: {:?}",
        rhino.skill_states
    );
}

#[test]
fn multi_tech_melting_point_and_independent_weapon_rotations() {
    let layout_yaml = br"
kind: layout
seed: 77
round: 1
sides:
  south:
    team: blue
    techs:
      melting_point: [electromagnetic_barrage, energy_diffraction]
    units:
    - {name: melting_point, index: 0, position: {x: -60, y: -80}}
    - {name: war_factory, index: 1, position: {x: 65, y: -95}}
    constructions:
    - {name: anti_armor_turret, index: 0, position: {x: 0, y: -40}}
  north:
    team: red
    units:
    - {name: fortress, index: 0, position: {x: -60, y: -80}}
    - {name: sledgehammer, index: 1, position: {x: 65, y: -60}}
    - {name: fang, index: 2, position: {x: 5, y: -60}}
";
    let session = engine()
        .prepare_session(
            DocumentKind::Layout,
            Path::new("weapons.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let computed = compute_round(&session.specs[0]).unwrap();
    let tl = &computed.timeline;

    let mp = tl
        .units
        .iter()
        .find(|u| u.kind == "melting_point")
        .expect("melting_point present");
    let slot_summary: Vec<(u16, &str, Option<&str>, &[i32])> = mp
        .skills
        .iter()
        .map(|s| {
            (
                s.slot,
                s.skill_key.as_str(),
                s.tech_key.as_deref(),
                s.weapon_indices.as_slice(),
            )
        })
        .collect();
    let (eb, ed) = ("electromagnetic_barrage", "energy_diffraction");
    assert_eq!(
        slot_summary,
        vec![
            (0, "main", None, &[0][..]),
            (1, eb, Some(eb), &[5, 6][..]),
            (2, ed, Some(ed), &[1][..]),
            (3, ed, Some(ed), &[2][..]),
            (4, ed, Some(ed), &[3][..]),
            (5, ed, Some(ed), &[4][..]),
        ]
    );

    let wf = tl
        .units
        .iter()
        .find(|u| u.kind == "war_factory")
        .expect("war_factory present");
    assert_eq!(wf.skills.len(), 4);
    assert_eq!(wf.spans[0].weapon_rotations.len(), 4);
    assert_eq!(
        wf.spans[0]
            .weapon_rotations
            .iter()
            .map(|w| (w.slot, w.weapon_index))
            .collect::<Vec<_>>(),
        vec![(0, 0), (1, 1), (2, 2), (3, 3)]
    );

    let turret = tl
        .buildings
        .iter()
        .find(|b| b.kind == "anti_armor_turret")
        .expect("anti_armor_turret present");
    assert_eq!(
        turret.category,
        mechcore_engine::timeline::BuildingCategory::Construction
    );
    assert!(turret.recorder_id.is_some());
    assert!(
        !turret.weapon_rotations.is_empty(),
        "construction turret must carry recorded weapon_rotations"
    );
}

#[test]
fn mind_control_emits_team_spans_controls_and_team_changed_event() {
    let layout_yaml = br"
kind: layout
seed: 101
round: 1
sides:
  south:
    team: blue
    units:
    - {name: hacker, index: 0, level: 3, position: {x: 5, y: -95}}
    - {name: fang, index: 1, position: {x: -65, y: -150}}
  north:
    team: red
    units:
    - {name: sledgehammer, index: 0, position: {x: 5, y: -50}}
    - {name: marksman, index: 1, position: {x: 120, y: -160}}
";
    let session = engine()
        .prepare_session(
            DocumentKind::Layout,
            Path::new("hacker.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let computed = compute_round(&session.specs[0]).unwrap();
    let tl = &computed.timeline;

    let hacked = tl
        .units
        .iter()
        .find(|u| u.original_team == 1 && u.teams.len() >= 2)
        .expect("at least one red unit is mind-controlled by hacker");
    assert_eq!(hacked.teams[0].team, 1);
    assert_eq!(hacked.teams[1].team, 0);
    assert_eq!(hacked.teams[0].to + 1, hacked.teams[1].from);
    assert!(
        !hacked.controls.is_empty(),
        "hacked unit must carry mind-control progress spans"
    );
    assert!(
        hacked
            .controls
            .iter()
            .any(|c| !c.sources.is_empty() && c.progress.values().iter().any(|&v| v > 0))
    );
    assert!(
        tl.events.iter().any(|e| {
            e.subject
                == Some(mechcore_mcfr::ObjectRef::new(
                    mechcore_mcfr::ObjectKind::Unit,
                    hacked.id,
                ))
                && matches!(
                    e.payload,
                    mechcore_engine::timeline::TimelineEventPayload::UnitTeamChanged {
                        previous_team: 1,
                        new_team: 0,
                    }
                )
                && e.tick == hacked.teams[1].from
        }),
        "expected UnitTeamChanged event aligned with teams[1].from"
    );
}

#[test]
fn phoenix_rebirth_splits_unit_spans_and_populates_rebirth_track() {
    let layout_yaml = br"
kind: layout
seed: 202
round: 1
sides:
  south:
    team: blue
    techs:
      phoenix: [quantum_reassembly]
    units:
    - {name: phoenix, index: 0, position: {x: 0, y: -50}}
    - {name: phoenix, index: 1, position: {x: -220, y: -260}}
    - {name: fortress, index: 2, position: {x: -220, y: -220}}
  north:
    team: red
    units:
    - {name: marksman, index: 0, level: 2, position: {x: -20, y: -60}}
    - {name: marksman, index: 1, level: 2, position: {x: 20, y: -60}}
    - {name: fortress, index: 2, position: {x: 220, y: -260}}
";
    let session = engine()
        .prepare_session(
            DocumentKind::Layout,
            Path::new("rebirth.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let computed = compute_round(&session.specs[0]).unwrap();
    let tl = &computed.timeline;

    let reborn = tl
        .units
        .iter()
        .find(|u| u.kind == "phoenix" && u.spans.len() >= 2)
        .expect("phoenix with quantum_reassembly must produce >= 2 alive spans");
    assert_eq!(reborn.spans[0].rebirth_count, 0);
    assert_eq!(reborn.spans[1].rebirth_count, 1);
    assert!(
        reborn.spans[0].to < reborn.spans[1].from,
        "alive spans must be strictly disjoint across the rebirth gap"
    );

    let rebirth = tl
        .rebirths
        .iter()
        .find(|r| r.unit_id == reborn.id)
        .expect("rebirth track present for reborn phoenix");
    assert!(!rebirth.spans.is_empty());
    let wait = &rebirth.spans[0];
    assert!(wait.from > reborn.spans[0].to);
    assert!(wait.to < reborn.spans[1].from);
    assert!(wait.duration > 0);
    assert!(wait.elapsed.values().windows(2).all(|w| w[0] <= w[1]));
    assert!(
        !wait.follow_targets.is_empty(),
        "quantum_reassembly rebirth must track follow_targets"
    );
}

#[test]
fn formations_experience_and_statistics_tracks_match_recording_and_settlement() {
    use mechcore_mcfr::Recording;

    let layout_yaml = br"
kind: layout
seed: 7
round: 1
sides:
  south:
    team: blue
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -120}}
    - {name: crawler, index: 1, position: {x: 5, y: -50}}
    constructions:
    - {name: anti_armor_turret, index: 0, position: {x: -60, y: -80}}
  north:
    team: red
    units:
    - {name: fang, index: 0, position: {x: 5, y: -50}}
    - {name: arclight, index: 1, position: {x: 0, y: -120}}
";
    let engine = engine();
    let layout = engine.parse_layout(layout_yaml).unwrap();
    let (_, recording) = engine
        .simulate_recording(
            &layout,
            None,
            mechcore_engine::Parallelism::Serial,
            &AtomicBool::new(false),
        )
        .unwrap();
    let computed = engine
        .timeline_from_layout(
            &layout,
            None,
            mechcore_engine::Parallelism::Serial,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(computed.warnings, Vec::<String>::new());
    let tl = &computed.timeline;

    // Formations experience tracks match recording tick-for-tick and settlement.
    assert_eq!(tl.formations.len(), 4);
    assert!(
        tl.formations
            .windows(2)
            .all(|w| w[0].formation_id < w[1].formation_id)
    );
    let settled: std::collections::BTreeMap<u64, i64> = recording
        .settlement()
        .formations
        .iter()
        .map(|f| (f.formation_id, (f.experience >> 32).max(0)))
        .collect();
    for f in &tl.formations {
        assert_eq!(f.settled_experience, settled[&f.formation_id]);
        assert!(f.max_experience > 0);
        let vals = f.experience.values();
        assert_eq!(vals.len(), usize::try_from(f.to - f.from + 1).unwrap());
        assert!(vals.iter().all(|&v| v >= 0));
    }
    assert!(
        tl.formations
            .iter()
            .any(|f| *f.experience.values().last().unwrap() > 0),
        "at least one formation must gain experience during combat"
    );

    // Statistics tracks are sorted, monotonic, and match MCFR tick-for-tick.
    assert!(!tl.statistics.is_empty());
    assert!(tl.statistics.windows(2).all(|w| {
        (w[0].team, w[0].recorder, w[0].recorder_id) < (w[1].team, w[1].recorder, w[1].recorder_id)
    }));
    let stat_index: std::collections::BTreeMap<_, _> = tl
        .statistics
        .iter()
        .map(|s| ((s.team, s.recorder, s.recorder_id), s))
        .collect();
    for s in &tl.statistics {
        for track in [&s.damage, &s.damage_real, &s.kills, &s.damage_taken] {
            let vals = track.values();
            assert_eq!(vals.len(), usize::try_from(s.to - s.from + 1).unwrap());
            assert!(vals.windows(2).all(|w| w[0] <= w[1]));
        }
    }
    for tick in 0..=recording.terminal_tick() {
        for st in &recording.state(tick).unwrap().statistics {
            let track = stat_index[&(st.team_id, st.recorder, st.recorder_id)];
            let at = usize::try_from(tick - track.from).unwrap();
            assert_eq!(track.damage.values()[at], i64::from(st.damage));
            assert_eq!(track.damage_real.values()[at], i64::from(st.damage_real));
            assert_eq!(track.kills.values()[at], i64::from(st.kills));
            assert_eq!(track.damage_taken.values()[at], i64::from(st.damage_taken));
        }
    }
    assert!(
        tl.statistics
            .iter()
            .any(|s| s.recorder == mechcore_mcfr::RecorderKind::Construction),
        "expected construction recorder entry for anti_armor_turret"
    );
}

#[test]
fn abyss_horizontal_vertical_and_emp_sweep_strokes_project_onto_attack_cycles() {
    let layout_yaml = br"
kind: layout
seed: 4242
round: 1
sides:
  south:
    team: blue
    techs: {marksman: [electromagnetic_shot]}
    units:
    - {name: abyss, index: 0, position: {x: 5, y: -125}}
    - {name: marksman, index: 1, position: {x: 0, y: -200}}
  north:
    team: red
    techs: {abyss: [vertical_sweep]}
    units:
    - {name: abyss, index: 0, position: {x: 5, y: -125}}
";
    let session = engine()
        .prepare_session(
            DocumentKind::Layout,
            Path::new("abyss-sweep.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let tl = &compute_round(&session.specs[0]).unwrap().timeline;

    let find_abyss = |team| {
        tl.units
            .iter()
            .find(|u| u.kind == "abyss" && u.original_team == team)
            .unwrap()
    };
    let (blue_abyss, red_abyss) = (find_abyss(0), find_abyss(1));
    assert_eq!(
        blue_abyss.skills[0].delivery_kind,
        mechcore_engine::timeline::SkillDeliveryKind::Sweep
    );
    assert_eq!(
        blue_abyss.skills[0].weapon_layout,
        mechcore_modpack::skills::WeaponLayout::Single
    );

    // Blue abyss has no vertical_sweep: its sweep runs horizontally (|dx| >> |dz|).
    let blue_cycle = blue_abyss
        .attack_cycles
        .iter()
        .find(|c| c.slot == 0 && c.sweep.is_some())
        .expect("blue abyss must emit runtime SweepStroke");
    let blue_stroke = blue_cycle.sweep.unwrap();
    assert_eq!((blue_stroke.width, blue_stroke.duration_ticks), (1_000, 40));
    assert!(blue_stroke.targets_air);
    assert!(
        (blue_stroke.end[0] - blue_stroke.start[0]).abs()
            > (blue_stroke.end[1] - blue_stroke.start[1]).abs()
    );
    let impact = blue_cycle.impact_tick.expect("sweep impact_tick");
    let att_end = blue_cycle.attacking_end_tick.expect("sweep end tick");
    assert!(blue_cycle.start_tick <= impact && impact < att_end && att_end <= blue_cycle.end_tick);

    // Consecutive horizontal sweeps alternate direction by 1-based totalAttackCount parity,
    // with odd first sweep facing +Z sweeping from -X toward +X.
    let blue_sweeps: Vec<_> = blue_abyss
        .attack_cycles
        .iter()
        .filter_map(|c| (c.slot == 0).then_some(c.sweep).flatten())
        .collect();
    assert!(blue_sweeps.len() >= 2);
    assert!(blue_sweeps[0].start[0] < blue_sweeps[0].end[0]);
    assert_eq!(
        (blue_sweeps[0].end[0] - blue_sweeps[0].start[0]).signum(),
        -(blue_sweeps[1].end[0] - blue_sweeps[1].start[0]).signum()
    );

    // Red abyss has vertical_sweep, then gets hit by Marksman EMP: cycles under EMP revert to horizontal.
    assert!(
        !red_abyss.tech_disabled.is_empty(),
        "red abyss should be EMP'd"
    );
    let is_emp = |tick: u32| {
        red_abyss
            .tech_disabled
            .iter()
            .any(|s| tick >= s.from && tick <= s.to)
    };
    let emp_stroke = red_abyss
        .attack_cycles
        .iter()
        .find(|c| c.slot == 0 && c.sweep.is_some() && is_emp(c.impact_tick.unwrap_or(c.start_tick)))
        .expect("red abyss fires at least one sweep while EMP-disabled")
        .sweep
        .unwrap();
    assert!(
        (emp_stroke.end[0] - emp_stroke.start[0]).abs()
            > (emp_stroke.end[1] - emp_stroke.start[1]).abs()
    );
    let seqs: Vec<u32> = red_abyss
        .attack_cycles
        .iter()
        .filter(|c| c.slot == 0)
        .map(|c| c.sequence)
        .collect();
    assert_eq!(
        seqs,
        (0..u32::try_from(seqs.len()).unwrap()).collect::<Vec<_>>()
    );
}

#[test]
fn centurion_melee_preemptive_span_and_skill_timings_project_accurately() {
    let layout_yaml = br"
kind: layout
seed: 777
round: 1
sides:
  south:
    team: blue
    techs:
      centurion: [dual_wield, melee_mode]
    units:
    - {name: centurion, index: 0, level: 4, position: {x: 5, y: -125}}
  north:
    team: red
    units:
    - {name: crawler, index: 0, position: {x: 5, y: -80}}
    - {name: crawler, index: 1, position: {x: 5, y: -130}}
    - {name: fortress, index: 2, level: 2, position: {x: 0, y: -180}}
    - {name: fortress, index: 3, level: 2, position: {x: 50, y: -180}}
";
    let session = engine()
        .prepare_session(
            DocumentKind::Layout,
            Path::new("centurion-preemptive.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let computed = compute_round(&session.specs[0]).unwrap();
    let tl = &computed.timeline;

    let cent = tl
        .units
        .iter()
        .find(|u| u.kind == "centurion")
        .expect("centurion present");

    let melee_meta = cent
        .skills
        .iter()
        .find(|sk| sk.skill_key == "melee_mode")
        .expect("melee_mode skill slot present");
    assert_eq!(melee_meta.tech_key.as_deref(), Some("melee_mode"));
    assert_eq!(
        melee_meta.scheduling,
        mechcore_engine::timeline::SlotSchedulingKind::FsmControlled
    );
    assert!(melee_meta.melee);
    assert_eq!(melee_meta.timing.attack_point_ms, 800);
    assert_eq!(melee_meta.timing.backswing_ms, 200);
    assert_eq!(melee_meta.timing.prepare_ms, 100);

    let dual_meta = cent
        .skills
        .iter()
        .find(|sk| sk.skill_key == "dual_wield")
        .expect("dual_wield skill slot present");
    assert_eq!(dual_meta.tech_key.as_deref(), Some("dual_wield"));
    assert_eq!(
        dual_meta.scheduling,
        mechcore_engine::timeline::SlotSchedulingKind::JoinGroup
    );
    assert_eq!(
        dual_meta.weapon_layout,
        mechcore_modpack::skills::WeaponLayout::Single
    );

    assert_eq!(
        cent.preemptive.len(),
        1,
        "centurion should enter permanent preemptive melee mode once ammo empties"
    );
    let pre = &cent.preemptive[0];
    assert_eq!(pre.slot, melee_meta.slot);
    assert_eq!(pre.skill_key, "melee_mode");
    let ready = pre
        .ready_tick
        .expect("centurion survives the 1.5s drop-gun transition");
    assert!(
        ready > pre.from,
        "melee_mode must have a non-zero transition window before ready_tick ({pre:?})"
    );
    assert!(
        ready - pre.from >= 28 && ready - pre.from <= 32,
        "1.5s transition at 20 TPS should span ~30 ticks, got {}",
        ready - pre.from
    );
    assert!(
        !cent.skill_lock_targets.is_empty(),
        "per-slot skill_lock_targets must be populated"
    );
}

#[test]
fn aerial_mode_void_eye_under_emp_emits_dynamic_domain_and_tech_disabled() {
    let layout_yaml = br"
kind: layout
seed: 909
round: 1
sides:
  south:
    team: blue
    techs:
      void_eye: [aerial_mode]
    units:
    - {name: void_eye, index: 0, level: 3, position: {x: 0, y: -120}}
  north:
    team: red
    techs:
      marksman: [electromagnetic_shot]
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -160}}
    - {name: fortress, index: 1, position: {x: 0, y: -120}}
";
    let session = engine()
        .prepare_session(
            DocumentKind::Layout,
            Path::new("void-eye-emp.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let computed = compute_round(&session.specs[0]).unwrap();
    let tl = &computed.timeline;

    let emp_eye = tl
        .units
        .iter()
        .find(|u| u.kind == "void_eye" && !u.tech_disabled.is_empty())
        .expect("at least one aerial void_eye hit by EMP");
    assert!(
        emp_eye
            .buffs
            .iter()
            .any(|b| b.key.as_deref() == Some("electromagnetic_shot")),
        "EMP BuffSpan must resolve semantic key: {:?}",
        emp_eye.buffs
    );
    assert!(
        tl.events.iter().any(|e| matches!(
            &e.payload,
            mechcore_engine::timeline::TimelineEventPayload::BuffApplied {
                buff_key: Some(key),
                ..
            } if key == "electromagnetic_shot"
        )),
        "BuffApplied event must carry semantic buff_key"
    );

    assert!(
        emp_eye.air,
        "opening Unit.air must stay true for aerial_mode void_eye even after EMP lands it"
    );
    let dom = emp_eye.spans[0]
        .domain
        .as_ref()
        .expect("EMP landing must materialize dynamic UnitSpan.domain track");
    let values = dom.values();
    assert_eq!(values[0], 1, "starts airborne");
    assert!(values.contains(&0), "lands to ground under EMP");
}

#[test]
fn production_line_track_resolves_semantic_source_key() {
    let layout_yaml = br"
kind: layout
seed: 42
round: 1
sides:
  south:
    team: blue
    techs:
      fortress: [fang_production]
    units:
    - {name: fortress, index: 0, position: {x: 0, y: -150}}
  north:
    team: red
    units:
    - {name: fortress, index: 0, position: {x: 0, y: -150}}
";
    let session = engine()
        .prepare_session(
            DocumentKind::Layout,
            Path::new("production.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    let tl = &compute_round(&session.specs[0]).unwrap().timeline;
    let producer = tl
        .units
        .iter()
        .find(|u| u.kind == "fortress" && u.original_team == 0)
        .expect("blue fortress present");
    assert_eq!(producer.production_lines.len(), 1);
    assert_eq!(producer.production_lines[0].source_key, "fang_production");
    assert_eq!(producer.custom_states, []);
    let json = serde_json::to_value(producer).unwrap();
    assert_eq!(json["production_lines"][0]["source_key"], "fang_production");
    assert!(json["production_lines"][0].get("source_id").is_none());
    assert!(json.get("custom_states").is_none());
}

fn simulate_expanded_outcome_json(layout_yaml: &str) -> serde_json::Value {
    let engine = engine();
    let layout = engine.parse_layout(layout_yaml.as_bytes()).unwrap();
    let cancel = AtomicBool::new(false);
    let (_, rec) = engine
        .simulate_recording(&layout, None, mechcore_engine::Parallelism::Serial, &cancel)
        .unwrap();
    let fight = engine
        .read_outcome_expanded(&rec)
        .unwrap()
        .fight_expanded()
        .unwrap();
    serde_json::to_value(&fight.outcome).unwrap()
}

#[test]
fn expanded_outcome_rebirth_mind_control_and_score_conservation() {
    let layout = "\
kind: layout
map: training_base
seed: 536648839
round: 2
sides:
  south:
    team: blue
    variants:
      hacker: [fortified]
    techs:
      phoenix: [quantum_reassembly]
    units:
    - {name: hacker, index: 0, position: {x: 5, y: -25}, level: 9}
    - {name: phoenix, index: 1, position: {x: -60, y: -40}}
    - {name: phoenix, index: 2, position: {x: 120, y: -260}}
  north:
    team: red
    techs:
      fortress: [anti_air_barrage]
    units:
    - {name: hacker, index: 0, position: {x: 5, y: -25}, equipments: [dominion_core]}
    - {name: steel_ball, index: 1, position: {x: 105, y: -50}}
    - {name: fortress, index: 2, position: {x: -40, y: -40}}
";
    let outcome = simulate_expanded_outcome_json(layout);
    for (side, opp) in [("blue", "red"), ("red", "blue")] {
        let s = &outcome[side];
        let u_sum: i64 = s["units"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["score"].as_i64().unwrap())
            .sum();
        let sum_sum: i64 = s
            .get("summons")
            .and_then(serde_json::Value::as_array)
            .map_or(0, |arr| {
                arr.iter().map(|m| m["score"].as_i64().unwrap()).sum()
            });
        let expected = u_sum
            + sum_sum
            + s["dynamic_score"].as_i64().unwrap()
            + s["turned_score"].as_i64().unwrap();
        assert_eq!(s["score"].as_i64().unwrap(), expected, "{side}: {s}");
        assert_eq!(s["score"], outcome[opp]["core_damage"], "{side}: {s}");
    }

    let blue_turned_from_units: i64 = outcome["blue"]["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["turned_score"].as_i64().unwrap())
        .sum();
    let red_turned_from_units: i64 = outcome["red"]["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["turned_score"].as_i64().unwrap())
        .sum();
    assert!(
        blue_turned_from_units > 0 || red_turned_from_units > 0,
        "expected mind-control turnover in {outcome}"
    );
    assert_eq!(
        outcome["red"]["turned_score"].as_i64().unwrap(),
        blue_turned_from_units
    );
    assert_eq!(
        outcome["blue"]["turned_score"].as_i64().unwrap(),
        red_turned_from_units
    );

    for unit in outcome["blue"]["units"].as_array().unwrap() {
        let idx = unit["index"].as_i64().unwrap();
        if idx == 1 || idx == 2 {
            let alive = usize::try_from(unit["alive"].as_u64().unwrap()).unwrap();
            let alive_reborn = usize::try_from(unit["alive_reborn"].as_u64().unwrap()).unwrap();
            let deaths = unit["death_ticks"].as_array().unwrap().len();
            let rebirth_deaths = unit
                .get("rebirth_death_ticks")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len);
            let reborn_deaths = unit
                .get("reborn_death_ticks")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len);
            assert_eq!(alive + deaths + reborn_deaths, 2, "unit={unit}");
            assert_eq!(rebirth_deaths, alive_reborn + reborn_deaths, "unit={unit}");
        }
    }
}

#[test]
fn expanded_outcome_rebirth_death_ticks() {
    let layout = "\
kind: layout
map: training_base
seed: 4242
round: 1
sides:
  south:
    team: blue
    techs:
      phoenix: [quantum_reassembly]
    units:
    - {name: phoenix, index: 0, position: {x: -60, y: -40}}
    - {name: phoenix, index: 1, position: {x: 120, y: -260}}
  north:
    team: red
    techs:
      fortress: [anti_air_barrage]
    units:
    - {name: fortress, index: 0, position: {x: 0, y: -40}}
";
    let outcome = simulate_expanded_outcome_json(layout);
    let near = &outcome["blue"]["units"][0];
    let far = &outcome["blue"]["units"][1];
    assert_eq!(near["index"], 0);
    assert_eq!(far["index"], 1);
    assert_eq!(near["alive"], 0);
    assert_eq!(near["alive_reborn"], 0);
    assert_eq!(near["death_ticks"].as_array().unwrap().len(), 0);
    let near_rebirth = near["rebirth_death_ticks"].as_array().unwrap();
    let near_reborn_deaths = near["reborn_death_ticks"].as_array().unwrap();
    assert_eq!(near_rebirth.len(), 2, "near={near}");
    assert_eq!(near_reborn_deaths.len(), 2, "near={near}");
    assert!(
        near_rebirth[0].as_u64().unwrap() < near_reborn_deaths[0].as_u64().unwrap(),
        "near={near}"
    );
    assert_eq!(far["alive"], 0);
    assert_eq!(far["alive_reborn"], 0);
    assert_eq!(far["death_ticks"].as_array().unwrap().len(), 2, "far={far}");
    assert!(far.get("rebirth_death_ticks").is_none(), "far={far}");
    assert!(far.get("reborn_death_ticks").is_none(), "far={far}");
}

#[test]
fn expanded_outcome_constructions_shields_missiles_summons_and_oils() {
    let layout = "\
kind: layout
map: training_base
seed: 4242
round: 3
sides:
  south:
    team: blue
    units:
    - {name: crawler, index: 0, position: {x: 5, y: -80}}
    - {name: mustang, index: 1, position: {x: 55, y: -120}}
    constructions:
    - {name: defensive_wall, index: 0, position: {x: 0, y: -35}}
    - {name: rapid_fire_turret, index: 1, position: {x: 80, y: -60}}
    contraptions:
    - {name: shield, index: 0, position: {x: -50, y: -110}}
    - {name: interceptor, index: 1, position: {x: 55, y: -65}}
    - {name: missile, index: 2, position: {x: 5, y: -65}}
    - {name: missile, index: 3, position: {x: 205, y: -255}}
    tactics:
    - {name: shield_airdrop, standing: {position: {x: -140, y: -140}}}
    - {name: wasp_swarm, positions: [{x: 0, y: -90}]}
    - {name: sticky_oil_bomb, positions: [{x: -30, y: -120}, {x: 75, y: -120}]}
  north:
    team: red
    units:
    - {name: crawler, index: 0, position: {x: 5, y: -40}}
    - {name: marksman, index: 1, position: {x: -60, y: -180}}
    constructions:
    - {name: anti_armor_turret, index: 0, position: {x: -80, y: -60}}
    contraptions:
    - {name: interceptor, index: 0, position: {x: -55, y: -65}}
    - {name: missile, index: 1, position: {x: -5, y: -65}}
    tactics:
    - {name: shield_airdrop, positions: [{x: 40, y: -90}]}
";
    let outcome = simulate_expanded_outcome_json(layout);
    assert_eq!(
        outcome["blue"]["constructions"].as_array().unwrap().len(),
        2
    );
    assert_eq!(outcome["red"]["constructions"].as_array().unwrap().len(), 1);
    assert_eq!(outcome["blue"]["shields"].as_array().unwrap().len(), 2);
    assert_eq!(outcome["red"]["shields"].as_array().unwrap().len(), 1);
    assert_eq!(outcome["blue"]["interceptors"].as_array().unwrap().len(), 1);
    let blue_missiles = outcome["blue"]["missiles"].as_array().unwrap();
    assert_eq!(blue_missiles.len(), 2);
    assert_eq!(blue_missiles[1]["index"], 3);
    assert_eq!(blue_missiles[1]["retained"], true);
    assert_eq!(blue_missiles[1]["status"], "untriggered");
    assert_ne!(blue_missiles[0]["status"], "untriggered");
    assert!(blue_missiles[0]["triggered_tick"].is_u64());
    assert!(blue_missiles[0]["target"].is_object());
    assert!(blue_missiles[0]["damage_real"].is_i64());
    assert!(blue_missiles[0]["kills"].is_i64());
    let summons = outcome["blue"]["summons"].as_array().unwrap();
    assert_eq!(summons.len(), 1);
    assert!(summons[0]["spawned"].as_u64().unwrap() <= 12);
    assert_eq!(
        summons[0]["alive"].as_u64().unwrap()
            + summons[0]["death_ticks"].as_array().unwrap().len() as u64,
        summons[0]["spawned"].as_u64().unwrap()
    );
    let oils = outcome["blue"]["oils"].as_array().unwrap();
    assert_eq!(oils.len(), 1);
    assert!(oils[0]["retained"].is_boolean());
}

#[test]
fn expanded_outcome_summon_square_scatter_all_assigned() {
    let layout = "\
kind: layout
map: training_base
seed: 4242
round: 3
sides:
  south:
    team: blue
    units:
    - {name: fortress, index: 0, position: {x: 0, y: -260}}
    tactics:
    - {name: wasp_swarm, positions: [{x: -180, y: -200}]}
    - {name: underground_threat, positions: [{x: 180, y: -200}]}
  north:
    team: red
    units:
    - {name: fortress, index: 0, position: {x: 0, y: -260}}
";
    let outcome = simulate_expanded_outcome_json(layout);
    let blue = &outcome["blue"];
    let summons = blue["summons"].as_array().unwrap();
    assert_eq!(summons.len(), 2, "blue={blue}");
    assert_eq!(summons[0]["spawned"], 12, "wasp_swarm={}", summons[0]);
    assert_eq!(
        summons[1]["spawned"], 36,
        "underground_threat={}",
        summons[1]
    );
    assert_eq!(blue["dynamic_score"], 0, "blue={blue}");
}

#[test]
fn expanded_outcome_same_tick_missile_absorbed_on_spawn() {
    let layout = "\
kind: layout
map: training_base
seed: 4242
round: 3
sides:
  south:
    team: blue
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -150}}
    contraptions:
    - {name: missile, index: 0, position: {x: 290, y: -10}}
    tactics:
    - {name: lightning_storm, positions: [{x: 0, y: 100}]}
  north:
    team: red
    units:
    - {name: crawler, index: 0, position: {x: -275, y: -20}}
    tactics:
    - {name: shield_airdrop, standing: {position: {x: -255, y: -10}}}
";
    let outcome = simulate_expanded_outcome_json(layout);
    let missiles = outcome["blue"]["missiles"].as_array().unwrap();
    assert_eq!(missiles.len(), 1, "missiles={missiles:?}");
    let m0 = &missiles[0];
    assert_eq!(m0["index"], 0);
    assert_eq!(m0["retained"], false);
    assert_eq!(m0["status"], "absorbed");
    assert_eq!(m0["triggered_tick"], 1);
    assert_eq!(m0["resolved_tick"], 1);
}

fn compute_layout_timeline_json(engine: &MechEngine, name: &str, yaml: &str) -> serde_json::Value {
    let session = engine
        .prepare_session(
            DocumentKind::Layout,
            Path::new(name),
            yaml.as_bytes(),
            None,
            None,
        )
        .unwrap();
    let computed = compute_round(&session.specs[0]).unwrap();
    serde_json::to_value(&computed.timeline).unwrap()
}

#[test]
fn timeline_projects_emp_immune_preemptive_duration_and_custom_states() {
    let engine = engine();
    let layout_modes = "\
kind: layout
map: training_base
seed: 4242
round: 1
sides:
  south:
    team: blue
    techs:
      centurion: [dual_wield, melee_mode]
      scorpion: [siege_mode]
      sabertooth: [field_entrenchment]
    units:
    - {name: centurion, index: 0, position: {x: 5, y: -75}}
    - {name: scorpion, index: 1, position: {x: -245, y: -255}}
    - {name: sabertooth, index: 2, position: {x: 245, y: -255}}
  north:
    team: red
    techs:
      marksman: [electromagnetic_shot]
    units:
    - {name: arclight, index: 0, position: {x: 0, y: -30}}
    - {name: marksman, index: 1, position: {x: 0, y: -260}}
    contraptions:
    - {name: shield, index: 0, position: {x: 0, y: -100}}
";
    let tl_json = compute_layout_timeline_json(&engine, "modes.yaml", layout_modes);

    let units = tl_json["units"].as_array().unwrap();
    let cent = units.iter().find(|u| u["kind"] == "centurion").unwrap();
    let melee_skill = cent["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["skill_key"] == "melee_mode")
        .unwrap();
    assert_eq!(melee_skill["emp_immune"], true);
    let pre = cent["preemptive"].as_array().unwrap();
    assert!(!pre.is_empty(), "centurion should enter melee preemptive");
    assert_eq!(pre[0]["duration_ticks"], 30);

    let saber = units.iter().find(|u| u["kind"] == "sabertooth").unwrap();
    let cs = saber["custom_states"].as_array().unwrap();
    assert!(
        cs.iter()
            .any(|s| s["machine"] == "siege_mode" && s["state"] == "entrenched"),
        "sabertooth custom_states={cs:?}"
    );
}

#[test]
fn timeline_projects_domain_transition_custom_states_and_death_explosion_radius() {
    let engine = engine();
    let layout_fly = "\
kind: layout
map: training_base
seed: 202
round: 1
sides:
  south:
    team: blue
    techs:
      wraith: [land_cruiser]
    units:
    - {name: wraith, index: 0, position: {x: 5, y: -55}}
  north:
    team: red
    techs:
      marksman: [electromagnetic_shot]
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -50}}
";
    let fly_json = compute_layout_timeline_json(&engine, "fly.yaml", layout_fly);
    let wraith = fly_json["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["kind"] == "wraith")
        .unwrap();
    assert!(wraith.get("fly_transitions").is_none());
    let cs = wraith["custom_states"].as_array().unwrap();
    assert!(
        cs.iter()
            .any(|s| s["machine"] == "domain_transition" && s["duration"] == 20),
        "expected timed domain_transition custom_state on EMP'd land_cruiser wraith: {cs:?}"
    );

    let layout_suicide = "\
kind: layout
map: training_base
seed: 303
round: 1
sides:
  south:
    team: blue
    techs:
      fire_badger: [scorching_charge]
    units:
    - {name: fire_badger, index: 0, position: {x: 5, y: -30}}
  north:
    team: red
    units:
    - {name: fortress, index: 0, position: {x: 0, y: -40}}
";
    let su_json = compute_layout_timeline_json(&engine, "suicide.yaml", layout_suicide);
    let badger = su_json["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["kind"] == "fire_badger")
        .unwrap();
    let pre_su = badger["preemptive"].as_array().unwrap();
    assert!(
        pre_su
            .iter()
            .any(|p| p["skill_key"] == "scorching_charge" && p["duration_ticks"] == 0),
        "expected scorching_charge preemptive with duration_ticks=0: {pre_su:?}"
    );
    let died_expl = su_json["events"].as_array().unwrap().iter().find(|e| {
        e["kind"] == "unit_died"
            && e["reason"] == "suicide"
            && e["explosion_radius"].as_i64().is_some_and(|r| r > 0)
    });
    assert!(
        died_expl.is_some(),
        "expected unit_died with reason=suicide and explosion_radius > 0"
    );
}

fn mk_crawler_side(source: mechcore_document::UnitSource) -> mechcore_document::r#match::SideState {
    mechcore_document::r#match::SideState {
        random_state: [5, 6, 7, 8],
        reactor_core: 3000,
        supply: 400,
        unlocked_units: Vec::new(),
        tower_strengthen_levels: vec![0, 0],
        next_index: mechcore_document::r#match::NextIndex {
            unit: 1,
            contraption: 0,
        },
        units: vec![mechcore_document::r#match::StateUnit {
            type_name: "crawler".into(),
            index: 0,
            value: Some(100),
            level: Some(1),
            source,
            recovered: false,
            position: Some(mechcore_document::Position { x: 5, y: -100 }),
            exp: None,
            rotated: None,
            equipments: Vec::new(),
            travelling: None,
            record_position: None,
            record_rotated: None,
        }],
        ..Default::default()
    }
}

#[test]
fn perks_variants_economy_projection_and_offline_combat_parity() {
    use mechcore_document::Position;
    use mechcore_document::r#match::{NextIndex, SideState, State};
    use mechcore_engine::mode::{project, rules, transition};

    let engine = engine();
    let mode = engine.mode().unwrap();
    let speed_spec = mode.rules.ids.perks["speed_specialist"];
    let adv_power = mode.rules.ids.perks["advanced_power_system"];
    let adv_off = mode.rules.ids.perks["advanced_offensive_tactics"];
    let phoenix_mp = mode
        .rules
        .ids
        .variant_id("phoenix", "mass_produced")
        .unwrap();
    let rhino_elite = mode.rules.ids.variant_id("rhino", "elite").unwrap();
    let rhino_berserk = mode.rules.ids.variant_id("rhino", "berserk").unwrap();
    let phoenix_id = mode.rules.unit_id_from_type("phoenix").unwrap();
    let rhino_id = mode.rules.unit_id_from_type("rhino").unwrap();
    let crawler_id = mode.rules.unit_id_from_type("crawler").unwrap();

    // Speed Specialist + stacked Advanced Power System + phoenix.mass_produced +
    // rhino.elite (economy-only) + rhino.berserk (behavior).
    let mut blue = SideState {
        random_state: [1, 2, 3, 4],
        reactor_core: 3000,
        supply: 1000,
        unlocked_units: vec![crawler_id, phoenix_id, rhino_id],
        tower_strengthen_levels: vec![0, 0],
        next_index: NextIndex {
            unit: 0,
            contraption: 0,
        },
        perks: vec![speed_spec, adv_power, adv_off, adv_off],
        variants: vec![phoenix_mp, rhino_elite, rhino_berserk],
        ..Default::default()
    };
    blue.perks.sort_unstable();
    blue.variants.sort_unstable();
    transition::open_allowances(mode, &mut blue);

    let ph_price = rules::unit_shop_price(mode, &blue, phoenix_id).unwrap();
    assert_eq!(ph_price.buy, 100);
    assert_eq!(ph_price.level, 1);
    let rh_price = rules::unit_shop_price(mode, &blue, rhino_id).unwrap();
    assert_eq!(rh_price.level, 2);

    for (unit, pos) in [
        (phoenix_id, Position { x: -40, y: -120 }),
        (rhino_id, Position { x: 45, y: -115 }),
    ] {
        blue = transition::step(
            mode,
            &blue,
            &Action::BuyUnit {
                unit,
                position: Some(pos),
                rotated: false,
            },
            None,
        )
        .unwrap();
    }
    assert_eq!(blue.units[0].value, Some(100));
    assert_eq!(blue.units[1].level, Some(2));

    let state = State {
        random_state: [9, 10, 11, 12],
        reinforce_pool: mechcore_document::r#match::PoolDelta::default(),
        reinforce_offers: None,
        blue,
        red: mk_crawler_side(mechcore_document::UnitSource::Joined),
    };
    let projected = project::project(mode, &state, &state, 3, mode.default_map_id(), 4242).unwrap();
    let proj_blue = projected.blue().unwrap();
    assert_eq!(
        proj_blue.modifiers,
        vec![
            "advanced_offensive_tactics",
            "advanced_offensive_tactics",
            "advanced_power_system",
            "speed_specialist",
        ]
    );
    let mut expected_vars = vec![phoenix_mp, rhino_berserk];
    expected_vars.sort_unstable();
    assert_eq!(proj_blue.variants, expected_vars);

    let map_slug = projected.map.as_deref().unwrap();
    let build_layout = |variants_block: &str| {
        format!(
            "kind: layout\nmap: {map_slug}\nseed: 4242\nround: 3\nsides:\n  south:\n    team: blue\n    modifiers: [advanced_offensive_tactics, advanced_offensive_tactics, advanced_power_system, speed_specialist]\n{variants_block}    units:\n    - {{name: phoenix, index: 0, position: {{x: -40, y: -120}}, source: joined}}\n    - {{name: rhino, index: 1, position: {{x: 45, y: -115}}, level: 2, source: joined}}\n  north:\n    team: red\n    units:\n    - {{name: crawler, index: 0, position: {{x: 5, y: -100}}, source: joined}}\n"
        )
    };
    let offline = engine
        .parse_layout(
            build_layout("    variants:\n      phoenix: [mass_produced]\n      rhino: [berserk]\n")
                .as_bytes(),
        )
        .unwrap();
    let baseline = engine.parse_layout(build_layout("").as_bytes()).unwrap();
    let cancel = AtomicBool::new(false);
    let (_, rec_proj) = engine
        .simulate_recording(
            &projected,
            None,
            mechcore_engine::Parallelism::Serial,
            &cancel,
        )
        .unwrap();
    let (_, rec_off) = engine
        .simulate_recording(
            &offline,
            None,
            mechcore_engine::Parallelism::Serial,
            &cancel,
        )
        .unwrap();
    let (_, rec_base) = engine
        .simulate_recording(
            &baseline,
            None,
            mechcore_engine::Parallelism::Serial,
            &cancel,
        )
        .unwrap();
    let fight_proj = engine.read_outcome(&rec_proj).unwrap().fight().unwrap();
    let fight_off = engine.read_outcome(&rec_off).unwrap().fight().unwrap();
    let fight_base = engine.read_outcome(&rec_base).unwrap().fight().unwrap();
    assert_eq!(fight_proj.trajectory, fight_off.trajectory);
    assert_eq!(fight_proj.outcome, fight_off.outcome);
    assert_ne!(fight_off.trajectory, fight_base.trajectory);
}

#[test]
fn round4_specialist_delivery_sell_never_restores_on_resume() {
    use mechcore_document::r#match::{
        MatchFormat, NextIndex, PanelSkill, PoolDelta, SideState, SkillTarget, State,
    };
    use mechcore_document::standalone::{StandaloneBody, StandaloneRound, StandaloneState};
    use mechcore_engine::mode::{codec, landing, project, transition};

    let engine = engine();
    let mode = engine.mode().unwrap();
    let map_id = mode.default_map_id();
    let map = mode.resolve_1v1_map(Some(map_id)).unwrap();
    let field_recovery = mode.rules.ids.tactics["field_recovery"];

    for (spec_slug, expected_unit) in [
        ("rhino_specialist", "rhino"),
        ("typhoon_specialist", "typhoon"),
    ] {
        let spec_id = mode.rules.ids.perks[spec_slug];
        let before_r4 = SideState {
            random_state: [1, 2, 3, 4],
            reactor_core: 3000,
            supply: 400,
            tower_strengthen_levels: vec![0, 0],
            battle_skills: vec![PanelSkill {
                index: 0,
                id: field_recovery,
                cooldown: 0,
                standing: Vec::new(),
                release: None,
            }],
            next_index: NextIndex {
                unit: 0,
                contraption: 0,
            },
            perks: vec![spec_id],
            ..Default::default()
        };
        let mut place = landing::placement_on_map(&mode.rules, map.clone(), false);
        let opened_r4 = transition::open_round(mode, &before_r4, 4, &mut place, None).unwrap();
        assert_eq!(opened_r4.units.len(), 1);
        assert_eq!(opened_r4.units[0].type_name, expected_unit);

        let sold = transition::step(
            mode,
            &opened_r4,
            &Action::ReleaseCommanderSkill {
                index: 0,
                id: field_recovery,
                target: SkillTarget::Unit(opened_r4.units[0].index),
            },
            None,
        )
        .unwrap();
        assert!(sold.units[0].recovered);

        let standalone = StandaloneState {
            build: Some(mode.rules.build.clone()),
            reinforce: Some(false),
            max_round: Some(10),
            map_id: Some(map_id),
            seed: 42,
            round: 4,
            body: StandaloneBody::Round(Box::new(StandaloneRound {
                state: State {
                    random_state: [9, 10, 11, 12],
                    reinforce_pool: PoolDelta::default(),
                    reinforce_offers: None,
                    blue: sold,
                    red: mk_crawler_side(mechcore_document::UnitSource::Legacy),
                },
                has_random_state: true,
                side_has_random_state: [true, true],
                tech_loadout: [None, None],
                explicit_shop: [true, false],
            })),
        };
        let json = codec::standalone_to_json_value(mode, &standalone, MatchFormat::Compact, false)
            .unwrap();
        let resumed = codec::parse_standalone_json_value(mode, &json).unwrap();
        let StandaloneBody::Round(resumed_round) = resumed.body else {
            panic!("expected round 4");
        };
        assert_eq!(resumed_round.state.blue.perks, vec![spec_id]);
        assert_eq!(resumed_round.state.blue.active_units().count(), 0);
        assert!(resumed_round.state.blue.units[0].recovered);

        let proj = project::project_side(
            mode,
            &resumed_round.state.blue,
            mechcore_document::Team::Blue,
            "blue",
        )
        .unwrap();
        assert!(proj.units.is_empty());
        assert!(proj.modifiers.is_empty());
        assert!(proj.variants.is_empty());

        let mut place5 = landing::placement_on_map(&mode.rules, map.clone(), false);
        let opened_r5 =
            transition::open_round(mode, &resumed_round.state.blue, 5, &mut place5, None).unwrap();
        assert!(opened_r5.units.is_empty());
    }
}
