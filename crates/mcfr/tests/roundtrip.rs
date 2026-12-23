#![cfg(feature = "archive")]

use std::{
    io::{Read, Write},
    path::Path,
};

use bytes::Bytes;
use mechcore_document::{Layout, game_build};
use mechcore_mcfr::{
    AttackPhase, BuffDataKind, BuffDataRef, BuffState, BuildingIdentity, BuildingKind,
    BuildingSkill, BuildingState, BuildingWeapon, CheckedSkill, ControlState, DamageStatistics,
    Domain, DurableContext, EnabledSkill, Event, EventPayload, ExpRange, FormationIdentity,
    FormationState, GaugeI32, HASH_PROFILE, Hashes, Identities, LiveUnitState, MCFR_FORMAT,
    McfrReader, McfrWriter, MissileIdentity, MotionState, ObjectKind, ObjectRef,
    PersonalShieldState, PoseClip, Producer, ProjectileReach, ProjectileState, QPlanar, QPose,
    QVec3, Rational, RebirthAction, RebirthState, RecorderKind, RvoExit, RvoNeighbour,
    RvoNeighbourKind, RvoSolve, RvoVec, RvoVo, ShieldControllerState, ShieldDestroyedReason,
    ShieldIdentity, ShieldOrigin, ShieldRoundPolicy, ShieldSourceKind, ShieldState,
    SkillAttackableCheck, SkillMachineState, SkillState, TargetCandidate, TargetRefs, TargetSearch,
    TargetSearchPath, TerrainApplicationState, TerrainEffectClock, TerrainGridState,
    TerrainIdentity, TerrainLogicLifetime, TerrainOrigin, TerrainRemovedReason, TerrainState,
    TerrainType, TransitionEvents, UnitIdentity, UnitOrigin, UnitPose, Visibility, WeaponState,
    WorldSnapshot,
};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde_json::json;

fn layout() -> Layout {
    mechcore_document::parse_yaml(
        br"kind: layout
seed: 42
round: 1
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -50}}
  contraptions:
  - {name: shield, index: 2, position: {x: 5, y: -95}}
  - {name: shield, index: 7, position: {x: -105, y: -95}}
red:
  units:
  - {name: phoenix, index: 0, position: {x: 0, y: -50}}
",
    )
    .unwrap()
}

fn unit_type(team: u32) -> u32 {
    let name = if team == 0 { "marksman" } else { "phoenix" };
    mechcore_document::CompiledCatalog::with_current(|catalog| {
        u32::try_from(catalog.unit_id_from_type(name).unwrap()).unwrap()
    })
}

fn identities(snapshot: &WorldSnapshot) -> Identities {
    let mut identities = Identities::default();
    for (team_id, name) in [(0, "marksman"), (1, "phoenix")] {
        let formation_id = u64::from(team_id) + 1;
        let unit_type_id = unit_type(team_id);
        let mut members = vec![formation_id];
        if team_id == 1 {
            members.extend(snapshot.rebirths.iter().map(|task| task.unit_id));
        }
        for unit_id in &members {
            identities.units.push(UnitIdentity {
                initial_max_life: None,
                level: 1,
                origin: UnitOrigin::Deployed { formation_id },
                original_team_id: team_id,
                unit_id: *unit_id,
                unit_type_id,
            });
        }
        identities.formations.push(FormationIdentity {
            formation_id,
            level: 1,
            members,
            name: name.into(),
            placement_index: 0,
            team_id,
            unit_type_id,
        });
    }
    for building in &snapshot.buildings {
        identities.buildings.push(BuildingIdentity {
            building_type_id: building.building_type_id,
            kind: BuildingKind::Tower,
            members: vec![building.building_id],
            name: if building.building_id == 2 {
                "research_center"
            } else {
                "energy_tower"
            }
            .into(),
            team_id: building.team_id,
        });
    }
    for shield in &snapshot.shields {
        identities.shields.push(ShieldIdentity {
            initial_max_energy: None,
            shield_id: shield.shield_id,
            team_id: shield.team_id,
            source: match shield.source_kind {
                ShieldSourceKind::OwnerAdvanced => ShieldOrigin::OwnerAdvanced {
                    owner: shield.owner.unwrap(),
                },
                ShieldSourceKind::Contraption => ShieldOrigin::Contraption {
                    contraption_index: 2,
                },
                _ => panic!("unexpected test shield"),
            },
        });
    }
    for terrain in &snapshot.terrains {
        identities.terrains.push(TerrainIdentity {
            terrain_id: terrain.terrain_id,
            team_id: terrain.team_id,
            terrain_type: terrain.terrain_type,
            origin: TerrainOrigin::Unit {
                owner: ObjectRef::new(ObjectKind::Unit, 2),
            },
        });
    }
    identities
}

#[test]
#[allow(clippy::too_many_lines)]
fn writes_and_reads_every_table() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fight.mcfr");
    let mut final_state = state(75);
    final_state.live_units[0].siege_elapsed = Some(0);
    let events = damage_events();
    let hashes = write_fight(&path, final_state.clone(), &events);

    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(MCFR_FORMAT, "0.29.0");
    assert_eq!(reader.producer(), Producer::Game);
    assert_eq!(reader.tick_count(), 1);
    assert_eq!(reader.terminal_tick(), 1);
    assert_eq!(reader.game_build(), game_build());
    assert_eq!(reader.context().match_seed, 42);
    assert_eq!(reader.layout(), &layout());
    assert_eq!(reader.identities(), &identities(&final_state));
    assert_eq!(reader.hashes(), &hashes);
    assert_eq!(
        reader.file_size_bytes(),
        std::fs::metadata(&path).unwrap().len()
    );
    // The state has no projectile, so its table is left out.
    assert_eq!(
        reader.member_sizes_bytes().keys().collect::<Vec<_>>(),
        [
            "buildings.parquet",
            "events.parquet",
            "formations.parquet",
            "identities.json",
            "layout.json",
            "meta.json",
            "rebirths.parquet",
            "shields.parquet",
            "statistics.parquet",
            "terrains.parquet",
            "ticks.parquet",
            "units.parquet",
        ]
    );
    assert!(reader.member_sizes_bytes().values().all(|size| *size > 0));
    assert!(reader.state(0).is_err());
    assert_eq!(reader.state(1).unwrap(), final_state);
    assert_eq!(reader.events(1).unwrap(), events);

    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(archive.len(), 12);
    assert!(archive.by_name("projectiles.parquet").is_err());
    for (index, name) in [
        "meta.json",
        "layout.json",
        "identities.json",
        "ticks.parquet",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(archive.by_index(index).unwrap().name().unwrap(), *name);
    }
    let mut embedded = String::new();
    archive
        .by_name("layout.json")
        .unwrap()
        .read_to_string(&mut embedded)
        .unwrap();
    assert_eq!(
        embedded,
        mechcore_document::layout::canonical_json(&layout()).unwrap()
    );
    let meta: serde_json::Value =
        serde_json::from_reader(archive.by_name("meta.json").unwrap()).unwrap();
    assert_eq!(meta.as_object().unwrap().len(), 9);
    assert_eq!(meta["game_build"], game_build());
    assert_eq!(meta["result_hash"], hashes.result_hash);
    assert_eq!(meta["hash_profile"], HASH_PROFILE);
    assert_eq!(
        meta["durable_context"],
        json!({
            "combat_round": 1,
            "logic_step": {"denominator": 10, "numerator": 1},
            "time_units_per_second": 10
        })
    );
    for name in [
        "formations.parquet",
        "statistics.parquet",
        "ticks.parquet",
        "units.parquet",
        "rebirths.parquet",
        "buildings.parquet",
        "shields.parquet",
        "terrains.parquet",
        "events.parquet",
    ] {
        let mut entry = archive.by_name(name).unwrap();
        assert_eq!(entry.compression(), zip::CompressionMethod::Stored);
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        assert_eq!(&bytes[..4], b"PAR1");
        assert_eq!(&bytes[bytes.len() - 4..], b"PAR1");
        let builder = ParquetRecordBatchReaderBuilder::try_new(Bytes::from(bytes)).unwrap();
        assert!(
            builder
                .metadata()
                .file_metadata()
                .key_value_metadata()
                .is_none_or(Vec::is_empty)
        );
        if name == "ticks.parquet" {
            assert!(builder.schema().field_with_name("tick_hash").is_ok());
            assert_eq!(builder.schema().fields().len(), 2);
        } else if name == "units.parquet" {
            assert!(
                builder
                    .schema()
                    .field_with_name("formation_id")
                    .unwrap()
                    .is_nullable()
            );
        } else if name == "rebirths.parquet" {
            assert_eq!(builder.schema().fields().len(), 8);
        } else if name == "buildings.parquet" {
            assert!(builder.schema().field_with_name("rotation").is_err());
        } else if name == "terrains.parquet" {
            assert!(builder.schema().field_with_name("active").is_err());
        } else if name == "events.parquet" {
            assert_eq!(builder.schema().fields().len(), 25);
            assert!(builder.schema().field_with_name("formation_id").is_err());
            let batch = builder.build().unwrap().next().unwrap().unwrap();
            assert_eq!(batch.num_rows(), 1);
            let amount = batch
                .column_by_name("amount")
                .unwrap()
                .as_any()
                .downcast_ref::<arrow_array::Int32Array>()
                .unwrap();
            assert_eq!(amount.value(0), 25);
            // A damage carries no position.
            assert!(batch.column_by_name("position").unwrap().is_null(0));
        }
    }
}

#[test]
fn building_state_has_no_rotation_in_canonical_hash_input() {
    let mut value = serde_json::to_value(&state(100).buildings[0]).unwrap();
    assert!(value.get("rotation").is_none());
    value["rotation"] = json!(24_273_083_116_i64);
    assert!(serde_json::from_value::<BuildingState>(value).is_err());
}

#[test]
fn publishing_never_replaces_a_target_created_during_recording() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("race.mcfr");
    let create = || McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout());
    let mut writer = create().unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    assert!(!path.exists());
    std::fs::write(&path, b"other writer").unwrap();
    assert!(
        writer
            .finish(&test_settlement(), &identities(&state(75)))
            .is_err()
    );
    assert!(create().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"other writer");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

/// Corrupt one logical part while keeping the rest of the archive, including
/// STORE headers and checksums, well formed.
fn rewrite_archive(source: &Path, target: &Path, edit: impl FnOnce(&mut Vec<(String, Vec<u8>)>)) {
    let mut input = zip::ZipArchive::new(std::fs::File::open(source).unwrap()).unwrap();
    let mut members = (0..input.len())
        .map(|index| {
            let mut entry = input.by_index(index).unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            (entry.name().unwrap().into_owned(), bytes)
        })
        .collect::<Vec<_>>();
    edit(&mut members);
    let mut output = zip::ZipWriter::new(std::fs::File::create(target).unwrap());
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true)
        .last_modified_time(zip::DateTime::default());
    for (name, payload) in members {
        output.start_file(name, options).unwrap();
        output.write_all(&payload).unwrap();
    }
    output.finish().unwrap();
}

#[test]
fn all_openers_reject_out_of_order_and_duplicate_members() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("original.mcfr");
    write_fight(&path, state(75), &damage_events());
    let reordered = directory.path().join("reordered.mcfr");
    rewrite_archive(&path, &reordered, |entries| entries.swap(0, 1));

    // ZipWriter itself forbids duplicate names. Append a second, identical
    // meta with a temporary name, then rename both of its headers in place.
    // All required members remain present even after ZIP name deduplication.
    let duplicate = directory.path().join("duplicate.mcfr");
    rewrite_archive(&path, &duplicate, |entries| {
        entries.push(("zeta.json".to_owned(), entries[0].1.clone()));
    });
    let mut bytes = std::fs::read(&duplicate).unwrap();
    let offsets = {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        let extra = archive.by_name("zeta.json").unwrap();
        [extra.header_start() + 30, extra.central_header_start() + 46]
    };
    for offset in offsets {
        let start = usize::try_from(offset).unwrap();
        let name = &mut bytes[start..start + b"zeta.json".len()];
        assert_eq!(name, b"zeta.json");
        name.copy_from_slice(b"meta.json");
    }
    std::fs::write(&duplicate, bytes).unwrap();
    for malformed in [reordered, duplicate] {
        assert!(McfrReader::open(&malformed).is_err());
        assert!(McfrReader::published(&malformed).is_err());
        assert!(mechcore_mcfr::McfrTables::open(&malformed).is_err());
    }
}

#[test]
fn invalid_meta_is_reported_before_invalid_parquet() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("original.mcfr");
    write_fight(&source, state(75), &damage_events());
    let corrupt = directory.path().join("bad-header.mcfr");
    rewrite_archive(&source, &corrupt, |entries| {
        let mut meta: serde_json::Value = serde_json::from_slice(&entries[0].1).unwrap();
        meta["hash_profile"] = json!("unsupported");
        meta.sort_all_objects();
        entries[0].1 = serde_json::to_vec(&meta).unwrap();
        assert_eq!(entries[3].0, "ticks.parquet");
        entries[3].1 = b"invalid parquet".to_vec();
    });
    for error in [
        McfrReader::open(&corrupt).err().unwrap(),
        McfrReader::published(&corrupt).unwrap_err(),
        mechcore_mcfr::McfrTables::open(&corrupt).err().unwrap(),
    ] {
        assert!(
            error.to_string().contains("unsupported hash profile"),
            "{error}"
        );
    }
}

#[test]
fn published_and_unrelated_queries_skip_corrupt_state() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("original.mcfr");
    let hashes = write_fight(&source, state(75), &damage_events());
    let corrupt = directory.path().join("bad-state.mcfr");
    rewrite_archive(&source, &corrupt, |entries| {
        let units = entries
            .iter_mut()
            .find(|(name, _)| name == "units.parquet")
            .unwrap();
        units.1 = b"invalid parquet".to_vec();
    });
    assert_eq!(McfrReader::published(&corrupt).unwrap().hashes, hashes);
    let tables = mechcore_mcfr::McfrTables::open(&corrupt).unwrap();
    assert_eq!(tables.batches("ticks").unwrap()[0].num_rows(), 1);
    assert!(tables.batches("units").is_err());
    assert!(McfrReader::open(&corrupt).is_err());
}

#[test]
fn table_batches_and_instruments_stay_in_their_tick_window() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tick-window.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let snapshot = state(75);
    // Two full batches early in the first window, with no buffered tail
    // when tick 1024 closes the group. One event starts the next group.
    let empty = TransitionEvents { events: Vec::new() };
    let one = damage_events();
    let batch = TransitionEvents {
        events: vec![one.events[0].clone(); 8192],
    };
    let sample = ExpRange {
        target: Some(ObjectRef::new(ObjectKind::Unit, 1)),
        before: vec![1],
        added: vec![2],
    };
    for tick in 1..=1025 {
        let events = match tick {
            1 | 2 => &batch,
            1025 => &one,
            _ => &empty,
        };
        writer.append_canonical_tick_ref(&snapshot, events).unwrap();
        if tick >= 1023 {
            writer
                .append_instrument(std::slice::from_ref(&sample))
                .unwrap();
        }
        if tick == 1024 {
            writer
                .append_instrument(std::slice::from_ref(&sample))
                .unwrap();
        }
    }
    writer
        .finish(&test_settlement(), &identities(&snapshot))
        .unwrap();
    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(reader.events(2).unwrap(), batch);
    assert_eq!(reader.events(1024).unwrap(), empty);
    assert_eq!(reader.events(1025).unwrap(), one);
    let observed = reader.instrument::<ExpRange>().unwrap().unwrap();
    assert_eq!(
        observed.iter().map(|(tick, _)| *tick).collect::<Vec<_>>(),
        [1023, 1024, 1024, 1025]
    );
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    for (member, expected) in [
        ("ticks.parquet", [1024, 1]),
        ("units.parquet", [2048, 2]),
        ("events.parquet", [16384, 1]),
        ("instrument/exp_range.parquet", [3, 1]),
    ] {
        let mut bytes = Vec::new();
        archive
            .by_name(member)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        let builder = ParquetRecordBatchReaderBuilder::try_new(Bytes::from(bytes)).unwrap();
        assert_eq!(
            builder
                .metadata()
                .row_groups()
                .iter()
                .map(parquet::file::metadata::RowGroupMetaData::num_rows)
                .collect::<Vec<_>>(),
            expected,
            "{member}"
        );
    }
}

#[test]
fn publication_checks_a_split_unit_tick_and_preserves_empty_ticks() {
    let directory = tempfile::tempdir().unwrap();
    let mut full = state(75);
    let mut ids = identities(&full);
    for unit_id in 4..=10 {
        ids.formations[1].members.push(unit_id);
        ids.units.push(UnitIdentity {
            unit_id,
            ..ids.units[1]
        });
        full.live_units.push(LiveUnitState {
            unit_id,
            ..full.live_units[1].clone()
        });
    }
    let mut empty = full.clone();
    empty.live_units.clear();
    empty.terrains[0].applications.clear();
    empty.rebirths[0].follow_target = None;
    let events = TransitionEvents { events: Vec::new() };
    for invalid in [false, true] {
        let path = directory.path().join(format!("split-{invalid}.mcfr"));
        let mut writer =
            McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
        // Nine units per tick put the first two units of tick 911 at the
        // end of the first 8192-row batch. Unit 10 is in the next batch.
        for _ in 1..=910 {
            writer.append_canonical_tick_ref(&full, &events).unwrap();
        }
        let mut split = full.clone();
        if invalid {
            split.live_units.last_mut().unwrap().formation_id = Some(1);
        }
        for state in [&split, &empty, &empty, &full, &empty] {
            writer.append_canonical_tick_ref(state, &events).unwrap();
        }
        let result = writer.finish(&test_settlement(), &ids);
        if invalid {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("tick 911") && error.contains("unit 10"),
                "{error}"
            );
            assert!(!path.exists());
        } else {
            let hashes = result.unwrap();
            let reader = McfrReader::open(&path).unwrap();
            assert_eq!(reader.hashes(), &hashes);
            for (tick, expected) in (911..).zip([&full, &empty, &empty, &full, &empty]) {
                assert_eq!(&reader.state(tick).unwrap(), expected);
            }
        }
    }
}

#[test]
fn a_single_tick_spanning_the_row_limit_splits_within_its_window() {
    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    struct Sample {
        value: u8,
    }

    impl mechcore_mcfr::InstrumentRow for Sample {
        const CHANNEL: &'static str = "samples";
    }

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("row-limit.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    let group = vec![Sample { value: 1 }; 100_000];
    for _ in 0..10 {
        writer.append_instrument(&group).unwrap();
    }
    writer.append_instrument(&[Sample { value: 2 }]).unwrap();
    writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut bytes = Vec::new();
    archive
        .by_name("instrument/samples.parquet")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    let builder = ParquetRecordBatchReaderBuilder::try_new(Bytes::from(bytes)).unwrap();
    let groups = builder.metadata().row_groups();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].num_rows(), 1_000_000);
    assert_eq!(groups[1].num_rows(), 1);
}

#[test]
fn reader_open_and_comparison_trust_stored_tick_hashes() {
    let directory = tempfile::tempdir().unwrap();
    let original_path = directory.path().join("original.mcfr");
    write_fight(&original_path, state(75), &damage_events());
    // The events of another fight, one damage point apart, swapped in.
    let other_path = directory.path().join("other.mcfr");
    let mut other_events = damage_events();
    other_events.events[0].payload = EventPayload::Damage {
        amount: 24,
        skill_slot: Some(0),
    };
    write_fight(&other_path, state(75), &other_events);
    let changed_path = directory.path().join("changed-events.mcfr");
    let mut original = zip::ZipArchive::new(std::fs::File::open(&original_path).unwrap()).unwrap();
    let mut other = zip::ZipArchive::new(std::fs::File::open(&other_path).unwrap()).unwrap();
    let mut changed = zip::ZipWriter::new(std::fs::File::create(&changed_path).unwrap());
    for index in 0..original.len() {
        let member = original.by_index(index).unwrap();
        if member.name().unwrap() == "events.parquet" {
            drop(member);
            changed
                .raw_copy_file(other.by_name("events.parquet").unwrap())
                .unwrap();
        } else {
            changed.raw_copy_file(member).unwrap();
        }
    }
    changed.finish().unwrap();

    let original = McfrReader::open(original_path).unwrap();
    let changed = McfrReader::open(changed_path).unwrap();
    assert_ne!(original.events(1).unwrap(), changed.events(1).unwrap());
    assert_eq!(original.hashes(), changed.hashes());
    assert_eq!(
        original.tick_hash(1).unwrap(),
        changed.tick_hash(1).unwrap()
    );
    assert_eq!(original.first_divergence(&changed).unwrap(), None);
    // Reading the tick rehashes what it holds, so it sees the swap the stored
    // hashes do not.
    assert_eq!(
        original.tick(1).unwrap().tick_hash,
        original.tick_hash(1).unwrap()
    );
    assert!(changed.tick(1).is_err());
}

#[test]
fn hash_only_timeline_matches_published_mcfr_hashes_without_creating_storage() {
    let directory = tempfile::tempdir().unwrap();
    let final_state = state(75);
    let events = damage_events();
    let mut hash_only = McfrWriter::hash_only(&context()).unwrap();
    hash_only.append_tick(final_state.clone(), &events).unwrap();
    let hashes = hash_only
        .finish(&test_settlement(), &Identities::default())
        .unwrap();
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);

    let path = directory.path().join("fight.mcfr");
    let published = write_fight(&path, final_state, &events);
    assert_eq!(hashes, published);
}

#[test]
fn producer_and_storage_do_not_change_the_result_hash() {
    let directory = tempfile::tempdir().unwrap();
    let published = write_fight(
        &directory.path().join("fight.mcfr"),
        state(75),
        &damage_events(),
    );
    let mut writer =
        McfrWriter::in_memory(Producer::Simulator, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    let memory = writer
        .finish_in_memory(test_settlement(), identities(&state(75)))
        .unwrap();
    assert_eq!(mechcore_mcfr::Recording::hashes(&memory), &published);
}

#[test]
fn inactive_carried_shield_controller_roundtrips_and_changes_the_hash() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("controller.mcfr");
    let mut snapshot = state(75);
    let shield = &mut snapshot.shields[0];
    shield.source_kind = ShieldSourceKind::OwnerAdvanced;
    shield.owner = Some(ObjectRef::new(ObjectKind::Unit, 1));
    shield.active = false;
    shield.active_order = None;
    shield.energy.current = 0;
    shield.controller = Some(ShieldControllerState {
        enabled: false,
        energy_record: 1234,
        recover_due_tick: Some(21),
    });
    let events = damage_events();
    let baseline = write_fight(&path, snapshot.clone(), &events);
    assert_eq!(McfrReader::open(path).unwrap().state(1).unwrap(), snapshot);
    for mutate in [
        |controller: &mut ShieldControllerState| controller.enabled = true,
        |controller: &mut ShieldControllerState| controller.energy_record -= 1,
        |controller: &mut ShieldControllerState| controller.recover_due_tick = None,
    ] {
        let mut changed = snapshot.clone();
        mutate(changed.shields[0].controller.as_mut().unwrap());
        assert_ne!(
            hash_tick(&context(), changed, &events).result_hash,
            baseline.result_hash
        );
    }
}

/// The hash of this fixture moves only with the definition, which is the
/// profile: a change here changes every pinned hash in the repository.
#[test]
fn the_result_hash_is_golden() {
    let hashes = hash_tick(&context(), state(75), &damage_events());
    assert_eq!(
        hashes.result_hash,
        "d3c98b8ab276a102cdcb23d4fe6707a9be58b6f18936e5b40fc21f8e9f32fc93"
    );
}

#[test]
fn profile_29_omits_only_the_four_default_fields() {
    let mut snapshot = state(75);
    snapshot.live_units[1].formation_id = None;
    snapshot.rebirths[0].follow_target = None;
    snapshot.shields[0].controller = Some(ShieldControllerState {
        enabled: true,
        energy_record: 0,
        recover_due_tick: None,
    });
    let state = serde_json::to_value(snapshot).unwrap();
    let unit = &state["live_units"][1];
    for key in ["rebirth_count", "siege_elapsed", "production_lines"] {
        assert!(unit.get(key).is_none());
    }
    assert!(state["buildings"][0].get("skill").is_none());
    for (row, field) in [
        (unit, "formation_id"),
        (&state["rebirths"][0], "follow_target"),
        (&state["shields"][0]["controller"], "recover_due_tick"),
    ] {
        assert_eq!(row.get(field), Some(&serde_json::Value::Null));
    }
    let payload = EventPayload::BattleSkillResolved {
        interrupted_by: None,
        position: QVec3 { x: 0, y: 1, z: -2 },
        radius: 0,
        sub_index: 7,
    };
    assert_eq!(
        serde_json::to_string(&payload).unwrap(),
        r#"{"kind":"battle_skill_resolved","interrupted_by":null,"position":{"x":0,"y":1,"z":-2},"radius":0,"sub_index":7}"#
    );
}

#[test]
fn invalid_rebirth_clocks_and_targets_are_rejected() {
    for mutate in [
        |task: &mut RebirthState| task.duration = 0,
        |task: &mut RebirthState| task.elapsed = -1,
        |task: &mut RebirthState| task.elapsed = task.duration,
        |task: &mut RebirthState| task.follow_target = Some(task.unit_id),
        |task: &mut RebirthState| task.follow_target = Some(0),
        |task: &mut RebirthState| task.action = RebirthAction::Standing,
    ] {
        let mut snapshot = state(75);
        mutate(&mut snapshot.rebirths[0]);
        assert!(snapshot.object_keys().is_err());
    }
}

#[test]
fn a_summon_without_a_live_row_needs_its_native_maximum() {
    use mechcore_document::{BattleSkillEntry, BattleSkillRelease, Position};
    use mechcore_mcfr::{Recording, SkillIdentity, UnitDeathReason};
    let mut layout = layout();
    let name = "rhino_assault";
    layout
        .blue
        .battle_skills
        .push(BattleSkillEntry::Release(BattleSkillRelease {
            type_name: name.into(),
            positions: vec![Position { x: 0, y: 0 }],
        }));
    let snapshot = state(75);
    let mut ids = identities(&snapshot);
    let position = QVec3 { x: 0, y: 0, z: 0 };
    ids.skills.push(SkillIdentity {
        layout_ordinal: 0,
        name: name.into(),
        positions: vec![position],
        skill_id: 1,
        skill_type_id: u32::try_from(mechcore_document::catalog::battle_skill_id(name).unwrap())
            .unwrap(),
        team_id: 0,
        trigger_tick: Some(1),
    });
    let unit_type_id = mechcore_document::CompiledCatalog::with_current(|catalog| {
        u32::try_from(catalog.unit_id_from_type("rhino").unwrap()).unwrap()
    });
    let skill = ObjectRef::new(ObjectKind::BattleSkill, 1);
    let unit = ObjectRef::new(ObjectKind::Unit, ids.units.len() as u64 + 1);
    ids.units.push(UnitIdentity {
        unit_id: unit.id,
        original_team_id: 0,
        level: 1,
        unit_type_id,
        origin: UnitOrigin::Summon { skill_id: 1 },
        initial_max_life: Some(1000),
    });
    let events = TransitionEvents {
        events: vec![
            Event {
                subject: Some(skill),
                source: None,
                source_team_id: Some(0),
                target: None,
                payload: EventPayload::BattleSkillResolved {
                    interrupted_by: None,
                    position,
                    radius: 20 << 32,
                    sub_index: 0,
                },
            },
            Event {
                subject: Some(unit),
                source: Some(skill),
                source_team_id: Some(0),
                target: None,
                payload: EventPayload::UnitCreated {
                    position,
                    team_id: 0,
                    unit_type_id,
                },
            },
            Event {
                subject: Some(unit),
                source: Some(skill),
                source_team_id: Some(0),
                target: None,
                payload: EventPayload::UnitDied {
                    position,
                    reason: UnitDeathReason::Combat,
                },
            },
        ],
    };
    let finish = |manifest| {
        let mut writer =
            McfrWriter::in_memory(Producer::Game, game_build(), &context(), &layout).unwrap();
        writer.append_tick(snapshot.clone(), &events).unwrap();
        writer.finish_in_memory(test_settlement(), manifest)
    };
    let valid = finish(ids.clone()).unwrap();
    let mut changed = ids.clone();
    changed.units.last_mut().unwrap().initial_max_life = Some(999);
    assert_eq!(finish(changed).unwrap().hashes(), valid.hashes());
    for invalid in [None, Some(0), Some(-1)] {
        let mut bad = ids.clone();
        bad.units.last_mut().unwrap().initial_max_life = invalid;
        assert!(finish(bad).is_err());
    }
    ids.shields[0].initial_max_energy = Some(1000);
    assert!(finish(ids).is_err());
}

#[test]
fn battle_skill_and_death_reasons_round_trip_in_their_own_namespaces() {
    use mechcore_document::{BattleSkillEntry, BattleSkillRelease, Position};
    use mechcore_mcfr::{BuildingDestroyedReason, SkillIdentity, UnitDeathReason};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("battle-skill.mcfr");
    let mut layout = layout();
    let name = "orbital_bombardment";
    layout
        .blue
        .battle_skills
        .push(BattleSkillEntry::Release(BattleSkillRelease {
            type_name: name.into(),
            positions: vec![Position { x: 0, y: 0 }],
        }));
    let mut snapshot = state(75);
    let mut manifest = identities(&snapshot);
    let position = QVec3 { x: 0, y: 0, z: 0 };
    manifest.skills.push(SkillIdentity {
        layout_ordinal: 0,
        name: name.into(),
        positions: vec![position],
        skill_id: 1,
        skill_type_id: u32::try_from(mechcore_document::catalog::battle_skill_id(name).unwrap())
            .unwrap(),
        team_id: 0,
        trigger_tick: Some(1),
    });
    let skill = ObjectRef::new(ObjectKind::BattleSkill, 1);
    let events = TransitionEvents {
        events: vec![
            Event {
                subject: Some(skill),
                source: None,
                source_team_id: Some(0),
                target: None,
                payload: EventPayload::BattleSkillResolved {
                    interrupted_by: Some(ObjectRef::new(ObjectKind::Shield, 1)),
                    position,
                    radius: 55,
                    sub_index: 0,
                },
            },
            Event {
                subject: Some(ObjectRef::new(ObjectKind::Unit, 3)),
                source: Some(skill),
                source_team_id: Some(0),
                target: None,
                payload: EventPayload::UnitDied {
                    position,
                    reason: UnitDeathReason::Combat,
                },
            },
            Event {
                subject: Some(ObjectRef::new(ObjectKind::Building, 1)),
                source: Some(skill),
                source_team_id: Some(0),
                target: None,
                payload: EventPayload::BuildingDestroyed {
                    position,
                    reason: BuildingDestroyedReason::Combat,
                },
            },
        ],
    };
    snapshot.buildings.clear();
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout).unwrap();
    writer.append_tick(snapshot.clone(), &events).unwrap();
    let hashes = writer.finish(&test_settlement(), &manifest).unwrap();
    let reader = McfrReader::open(path).unwrap();
    assert_eq!(reader.events(1).unwrap(), events);
    assert_eq!(reader.identities(), &manifest);
    let mut changed = events.clone();
    changed.events[1].source = Some(ObjectRef::new(ObjectKind::Unit, 1));
    let combat = hash_tick(&context(), snapshot.clone(), &changed);
    changed.events[1].payload = EventPayload::UnitDied {
        position,
        reason: UnitDeathReason::DominionCore,
    };
    assert_ne!(combat, hash_tick(&context(), snapshot.clone(), &changed));
    for mutate in [
        |event: &mut EventPayload| {
            if let EventPayload::BattleSkillResolved { interrupted_by, .. } = event {
                *interrupted_by = None;
            }
        },
        |event: &mut EventPayload| {
            if let EventPayload::BattleSkillResolved { sub_index, .. } = event {
                *sub_index = 1;
            }
        },
        |event: &mut EventPayload| {
            if let EventPayload::BattleSkillResolved { radius, .. } = event {
                *radius = 0;
            }
        },
    ] {
        let mut changed = events.clone();
        mutate(&mut changed.events[0].payload);
        assert_ne!(hashes, hash_tick(&context(), snapshot.clone(), &changed));
    }
}

#[test]
fn hash_reads_every_field_of_the_state_and_events() {
    let baseline_state = state(75);
    let baseline_events = damage_events();
    let baseline = hash_tick(&context(), baseline_state.clone(), &baseline_events);

    for mutate in [
        |state: &mut WorldSnapshot| state.live_units[0].position.x += 1,
        |state: &mut WorldSnapshot| state.live_units[0].body_rotation += 1,
        |state: &mut WorldSnapshot| state.live_units[1].rebirth_count += 1,
        |state: &mut WorldSnapshot| state.live_units[1].siege_elapsed = Some(0),
        |state: &mut WorldSnapshot| state.rebirths[0].position.y -= 1,
        |state: &mut WorldSnapshot| state.live_units[0].formation_id = None,
        |state: &mut WorldSnapshot| state.rebirths[0].team_id = 0,
        |state: &mut WorldSnapshot| state.rebirths[0].elapsed += 1,
        |state: &mut WorldSnapshot| state.rebirths[0].duration += 1,
        |state: &mut WorldSnapshot| state.rebirths[0].action = RebirthAction::Following,
        |state: &mut WorldSnapshot| state.rebirths[0].follow_target = None,
        |state: &mut WorldSnapshot| state.live_units[0].turret_rotation = Some(8 << 32),
        |state: &mut WorldSnapshot| state.live_units[0].velocity.z += 1,
        |state: &mut WorldSnapshot| state.live_units[0].life.current -= 1,
        |state: &mut WorldSnapshot| state.live_units[0].motion_state = MotionState::Attacking,
        |state: &mut WorldSnapshot| state.live_units[0].buffs[0].elapsed += 1,
        |state: &mut WorldSnapshot| state.live_units[0].buffs[0].stacks += 1,
        |state: &mut WorldSnapshot| state.live_units[0].buffs[0].source = None,
        |state: &mut WorldSnapshot| state.live_units[0].buffs[0].source_team += 1,
        |state: &mut WorldSnapshot| state.live_units[0].buffs[0].duration -= 1,
        |state: &mut WorldSnapshot| state.live_units[0].buffs[0].step += 1,
        |state: &mut WorldSnapshot| state.live_units[0].buffs[0].data.id += 1,
        |state: &mut WorldSnapshot| {
            state.live_units[0].buffs[0].data.kind = BuffDataKind::Technology;
        },
        |state: &mut WorldSnapshot| state.live_units[0].buffs.reverse(),
    ] {
        let mut changed = baseline_state.clone();
        mutate(&mut changed);
        assert_ne!(
            baseline.result_hash,
            hash_tick(&context(), changed, &baseline_events).result_hash
        );
    }

    let mut changed_events = baseline_events.clone();
    changed_events.events[0].payload = EventPayload::Damage {
        amount: 24,
        skill_slot: Some(0),
    };
    assert_ne!(
        baseline.result_hash,
        hash_tick(&context(), baseline_state.clone(), &changed_events).result_hash
    );
}

/// The durable context is metadata beside the timeline, not a hash input.
#[test]
fn hash_does_not_read_the_durable_context() {
    let baseline = hash_tick(&context(), state(75), &damage_events());
    let mut changed_context = context();
    changed_context.logic_step = Rational {
        numerator: 1,
        denominator: 20,
    };
    let changed = hash_tick(&changed_context, state(75), &damage_events());
    assert_eq!(baseline.result_hash, changed.result_hash);
}

#[test]
fn hash_preserves_native_event_order() {
    let mut ordered = damage_events();
    ordered.events.push(Event {
        subject: None,
        source: None,
        source_team_id: None,
        target: Some(ObjectRef::new(ObjectKind::Unit, 1)),
        payload: EventPayload::Healing { amount: 10 },
    });
    let baseline = hash_tick(&context(), state(75), &ordered);
    ordered.events.reverse();
    let reversed = hash_tick(&context(), state(75), &ordered);
    assert_ne!(baseline.result_hash, reversed.result_hash);
}

#[test]
fn embedded_layout_is_not_a_hash_input() {
    let mut other = layout();
    other.blue.units[0].position.x = 20;
    let directory = tempfile::tempdir().unwrap();
    let events = damage_events();
    let left = write_fight(&directory.path().join("left.mcfr"), state(75), &events);
    let path = directory.path().join("right.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &other).unwrap();
    writer.append_tick(state(75), &events).unwrap();
    let right = writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();
    assert_eq!(left, right);
    assert_eq!(McfrReader::open(path).unwrap().layout(), &other);
}

#[test]
fn embedded_layout_rejects_invalid_placements() {
    let mut bad = layout();
    bad.blue.units[0].position.x = -310;
    bad.blue.units[0].position.y = 20;
    assert!(McfrWriter::in_memory(Producer::Game, game_build(), &context(), &bad).is_err());
}

#[test]
fn writer_refuses_a_live_formation_that_disagrees_with_its_identity() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-formations.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let mut invalid = state(75);
    invalid.live_units[0].formation_id = Some(2);
    writer.append_tick(invalid, &damage_events()).unwrap();
    assert!(
        writer
            .finish(&test_settlement(), &identities(&state(75)))
            .is_err()
    );
    assert!(!path.exists());
}

#[test]
fn rebirths_are_ordered_before_hashing_and_storage() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rebirths.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let mut ordered = state(75);
    ordered.rebirths.push(RebirthState {
        unit_id: 4,
        ..ordered.rebirths[0]
    });
    let mut reversed = ordered.clone();
    reversed.rebirths.reverse();
    writer
        .append_tick(reversed.clone(), &damage_events())
        .unwrap();
    assert_eq!(
        writer
            .finish(&test_settlement(), &identities(&ordered))
            .unwrap(),
        hash_tick(&context(), ordered.clone(), &damage_events())
    );
    assert_eq!(McfrReader::open(path).unwrap().state(1).unwrap(), ordered);

    for borrowed in [false, true] {
        let mut writer = McfrWriter::hash_only(&context()).unwrap();
        writer
            .append_canonical_tick_ref(&ordered, &damage_events())
            .unwrap();
        let result = if borrowed {
            writer.append_canonical_tick_ref(&reversed, &damage_events())
        } else {
            writer.append_canonical_tick(reversed.clone(), &damage_events())
        };
        assert!(result.unwrap_err().to_string().contains("canonical order"));
        assert!(
            writer
                .finish(&test_settlement(), &identities(&state(75)))
                .is_err()
        );
    }
}

#[test]
fn rebirths_share_the_positive_unique_ids_of_live_units() {
    for unit_id in [0, 1, 3] {
        let mut writer = McfrWriter::hash_only(&context()).unwrap();
        writer.append_tick(state(100), &damage_events()).unwrap();
        let mut invalid = state(75);
        invalid.rebirths.push(RebirthState {
            unit_id,
            ..invalid.rebirths[0]
        });
        assert!(writer.append_tick(invalid, &damage_events()).is_err());
        assert!(writer.append_tick(state(75), &damage_events()).is_err());
        assert!(
            writer
                .finish(&test_settlement(), &identities(&state(75)))
                .is_err()
        );
    }
}

#[test]
fn invalid_events_permanently_stop_every_writer() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-events.mcfr");
    let mut invalid = damage_events();
    invalid.events[0].target = None;
    let mut memory =
        McfrWriter::in_memory(Producer::Game, game_build(), &context(), &layout()).unwrap();
    let mut file =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let mut hash = McfrWriter::hash_only(&context()).unwrap();
    for writer in [&mut memory, &mut file, &mut hash] {
        writer.append_tick(state(100), &damage_events()).unwrap();
        writer.append_instrument::<TargetRefs>(&[]).unwrap();
        let error = writer
            .append_canonical_tick_ref(&state(75), &invalid)
            .unwrap_err();
        assert!(error.to_string().contains("damage event requires target"));
        assert!(writer.append_instrument::<TargetRefs>(&[]).is_err());
        assert!(
            writer
                .append_canonical_tick_ref(&state(75), &damage_events())
                .is_err()
        );
        assert!(
            writer
                .append_canonical_tick(state(75), &damage_events())
                .is_err()
        );
        assert!(writer.append_tick(state(75), &damage_events()).is_err());
    }
    assert!(
        memory
            .finish_in_memory(test_settlement(), identities(&state(75)))
            .is_err()
    );
    assert!(
        hash.finish(&test_settlement(), &identities(&state(75)))
            .is_err()
    );
    assert!(
        file.finish(&test_settlement(), &identities(&state(75)))
            .is_err()
    );
    assert!(!path.exists());
}

#[test]
fn failed_instrument_appends_cannot_be_retried_or_published() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct InvalidChannel;

    impl mechcore_mcfr::InstrumentRow for InvalidChannel {
        const CHANNEL: &'static str = "invalid channel";
    }

    let mut hash = McfrWriter::hash_only(&context()).unwrap();
    assert!(hash.append_instrument::<TargetRefs>(&[]).is_err());
    assert!(hash.append_tick(state(75), &damage_events()).is_err());

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-channel.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    assert!(writer.append_instrument(&[InvalidChannel]).is_err());
    assert!(writer.append_instrument::<TargetRefs>(&[]).is_err());
    assert!(writer.append_tick(state(75), &damage_events()).is_err());
    assert!(
        writer
            .finish(&test_settlement(), &identities(&state(75)))
            .is_err()
    );
    assert!(!path.exists());
}

#[test]
fn writer_rejects_partial_projectile_channel() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-event.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let events = TransitionEvents {
        events: vec![Event {
            subject: Some(ObjectRef::new(ObjectKind::Projectile, 1)),
            source: Some(ObjectRef::new(ObjectKind::Unit, 1)),
            source_team_id: Some(1),
            target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
            payload: EventPayload::ProjectileReleased {
                skill_slot: Some(0),
                weapon_index: None,
            },
        }],
    };
    assert!(writer.append_tick(state(100), &events).is_err());
    assert!(!path.exists());
}

fn sentry(projectile_id: u64) -> (Layout, WorldSnapshot, Identities, TransitionEvents) {
    let mut layout = layout();
    layout.blue.contraptions[1].type_name = "missile".into();
    let mut snapshot = state(75);
    let target = Some(ObjectRef::new(ObjectKind::Unit, 2));
    snapshot.projectiles.push(ProjectileState {
        projectile_id,
        team_id: 0,
        owner: None,
        position: QVec3 { x: 0, y: 0, z: 0 },
        target,
        cached_target_position: QVec3 { x: 0, y: 0, z: 0 },
        cached_target_radius: 0,
        move_range: 140 << 32,
        life: GaugeI32 {
            current: 1,
            maximum: 1,
        },
        spawn_containing_shields: vec![],
    });
    let mut ids = identities(&snapshot);
    ids.missiles.push(MissileIdentity {
        projectile_id,
        team_id: 0,
        contraption_index: 7,
    });
    let events = TransitionEvents {
        events: vec![Event {
            subject: Some(ObjectRef::new(ObjectKind::Projectile, projectile_id)),
            source: None,
            source_team_id: None,
            target,
            payload: EventPayload::ProjectileReleased {
                skill_slot: None,
                weapon_index: None,
            },
        }],
    };
    (layout, snapshot, ids, events)
}

#[test]
fn missile_identity_requires_an_ownerless_release_and_a_spent_device() {
    let (layout, snapshot, ids, events) = sentry(1);
    let finish = |state, batch: &TransitionEvents, settlement, manifest| {
        let mut writer =
            McfrWriter::in_memory(Producer::Game, game_build(), &context(), &layout).unwrap();
        writer.append_tick(state, batch).unwrap();
        writer.finish_in_memory(settlement, manifest)
    };
    finish(snapshot.clone(), &events, test_settlement(), ids.clone()).unwrap();
    let mut retained = test_settlement();
    retained.teams[0].retained_contraptions.push(7);
    assert!(finish(snapshot.clone(), &events, retained, ids.clone()).is_err());

    let empty = TransitionEvents { events: vec![] };
    assert!(finish(snapshot.clone(), &empty, test_settlement(), ids.clone()).is_err());
    // A mine can be cleared before it fires. It is neither retained nor a missile identity.
    finish(state(75), &empty, test_settlement(), identities(&snapshot)).unwrap();

    let owner = Some(ObjectRef::new(ObjectKind::Unit, 1));
    let mut unit_release = events.clone();
    unit_release.events[0].source = owner;
    unit_release.events[0].source_team_id = Some(0);
    assert!(finish(state(75), &unit_release, test_settlement(), ids.clone()).is_err());
    let mut wrong = snapshot.clone();
    wrong.projectiles[0].owner = owner;
    assert!(finish(wrong, &events, test_settlement(), ids.clone()).is_err());
    let mut wrong = snapshot;
    wrong.projectiles[0].team_id = 1;
    assert!(finish(wrong, &events, test_settlement(), ids.clone()).is_err());

    let mut hit = events;
    let missile = hit.events[0].subject;
    hit.events.push(Event {
        subject: missile,
        source: missile,
        source_team_id: Some(0),
        target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
        payload: EventPayload::Damage {
            amount: 25,
            skill_slot: None,
        },
    });
    finish(state(75), &hit, test_settlement(), ids.clone()).unwrap();
    hit.events[1].source_team_id = Some(1);
    assert!(finish(state(75), &hit, test_settlement(), ids.clone()).is_err());
    hit.events[1].source_team_id = Some(0);
    hit.events[1].source = owner;
    assert!(finish(state(75), &hit, test_settlement(), ids).is_err());
}

#[test]
fn only_explicit_ownerless_releases_require_missile_identities() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sentry.mcfr");
    let (layout, mut snapshot, ids, events) = sentry(2);
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout).unwrap();
    // The live-game recorder may first observe a projectile in the snapshot, without a release hook.
    let mut first = snapshot.clone();
    first.projectiles[0].projectile_id = 1;
    snapshot.projectiles.insert(0, first.projectiles[0].clone());
    writer
        .append_tick(first, &TransitionEvents { events: vec![] })
        .unwrap();
    writer.append_tick(snapshot, &events).unwrap();
    let hashes = writer.finish(&test_settlement(), &ids).unwrap();
    assert_eq!(McfrReader::open(&path).unwrap().identities(), &ids);

    let missing = directory.path().join("missing-missile.mcfr");
    rewrite_archive(&path, &missing, |entries| {
        let mut manifest: serde_json::Value = serde_json::from_slice(&entries[2].1).unwrap();
        manifest["missiles"] = json!([]);
        manifest.sort_all_objects();
        entries[2].1 = serde_json::to_vec(&manifest).unwrap();
    });
    assert_eq!(McfrReader::published(&missing).unwrap().hashes, hashes);
    assert!(
        McfrReader::open(&missing)
            .err()
            .unwrap()
            .to_string()
            .contains("missile")
    );
}

/// A searching construction's skill, its lock and its weapons' facing, comes
/// back as written; a building without one has none.
#[test]
fn a_construction_skill_round_trips() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("construction-skill.mcfr");
    let mut armed = state(75);
    let mut turret = armed.buildings[0].clone();
    armed.buildings[0].team_id = 0;
    turret.building_id = 2;
    turret.skill = Some(BuildingSkill {
        lock_target: Some(ObjectRef::new(ObjectKind::Unit, 1)),
        weapons: vec![BuildingWeapon {
            weapon_index: 0,
            rotation: 204 << 32,
        }],
    });
    armed.buildings.push(turret);
    let mut idle = armed.buildings[1].clone();
    idle.building_id = 3;
    idle.position.x += 20;
    idle.skill = Some(BuildingSkill {
        lock_target: None,
        weapons: vec![BuildingWeapon {
            weapon_index: 0,
            rotation: 180 << 32,
        }],
    });
    armed.buildings.push(idle);
    write_fight(&path, armed.clone(), &damage_events());
    let read = McfrReader::open(&path).unwrap().state(1).unwrap();
    assert_eq!(read.buildings, armed.buildings);
    assert_eq!(read.buildings[0].skill, None);
}

#[test]
fn shield_events_and_projectile_absorption_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shield-events.mcfr");
    let shield = ObjectRef::new(ObjectKind::Shield, 1);
    let projectile = ObjectRef::new(ObjectKind::Projectile, 1);
    let owner = ObjectRef::new(ObjectKind::Unit, 2);
    let temporary = ObjectRef::new(ObjectKind::Shield, 2);
    let events = TransitionEvents {
        events: vec![
            Event {
                subject: Some(projectile),
                source: Some(owner),
                source_team_id: Some(1),
                target: None,
                payload: EventPayload::ProjectileReleased {
                    skill_slot: Some(0),
                    weapon_index: Some(0),
                },
            },
            Event {
                subject: Some(projectile),
                source: Some(owner),
                source_team_id: Some(1),
                target: None,
                payload: EventPayload::ProjectileRemoved {
                    position: QVec3 { x: 4, y: 5, z: 6 },
                    intercepted: false,
                    absorbed_by: Some(shield),
                },
            },
            Event {
                subject: Some(temporary),
                source: Some(owner),
                source_team_id: Some(1),
                target: None,
                payload: EventPayload::ShieldCreated {
                    team_id: 1,
                    source_kind: ShieldSourceKind::SpawnedTemporary,
                    position: QVec3 { x: 7, y: 8, z: 9 },
                },
            },
            Event {
                subject: Some(temporary),
                source: None,
                source_team_id: None,
                target: None,
                payload: EventPayload::ShieldDestroyed {
                    position: QVec3 { x: 4, y: 5, z: 6 },
                    reason: ShieldDestroyedReason::Unknown,
                },
            },
        ],
    };
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let mut manifest = identities(&state(75));
    manifest.shields.push(ShieldIdentity {
        initial_max_energy: None,
        shield_id: 2,
        team_id: 1,
        source: ShieldOrigin::SpawnedTemporary { owner },
    });
    writer.append_tick(state(75), &events).unwrap();
    writer.finish(&test_settlement(), &manifest).unwrap();
    assert_eq!(McfrReader::open(&path).unwrap().events(1).unwrap(), events);
}

#[test]
fn writer_rejects_projectile_as_terrain_created_source() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-terrain-source.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let events = TransitionEvents {
        events: vec![Event {
            subject: Some(ObjectRef::new(ObjectKind::Terrain, 1)),
            source: Some(ObjectRef::new(ObjectKind::Projectile, 1)),
            source_team_id: Some(1),
            target: None,
            payload: EventPayload::TerrainCreated {
                team_id: Some(1),
                terrain_type: TerrainType::Fire,
                position: QVec3 { x: 8, y: 0, z: 12 },
                radius: 12_i64 << 32,
            },
        }],
    };
    assert!(writer.append_tick(state(75), &events).is_err());
    assert!(!path.exists());
}

#[test]
fn zero_radius_terrain_round_trips_and_negative_radius_is_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("zero-radius.mcfr");
    let mut snapshot = state(100);
    snapshot.terrains[0].radius = 0;
    snapshot.terrains[0].terrain_type = TerrainType::Fire;
    snapshot.terrains[0].grid = None;
    snapshot.terrains[0].logic_lifetime = None;
    snapshot.terrains[0].remaining_rounds = None;
    snapshot.terrains[0].applications.clear();
    let events = TransitionEvents { events: Vec::new() };
    let hashes = write_fight(&path, snapshot.clone(), &events);
    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(reader.state(1).unwrap(), snapshot);
    assert_eq!(reader.hashes(), &hashes);
    snapshot.terrains[0].radius = -1;
    assert!(snapshot.object_keys().is_err());
}

#[test]
fn terrain_events_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("terrain-events.mcfr");
    let terrain = ObjectRef::new(ObjectKind::Terrain, 1);
    let events = TransitionEvents {
        events: vec![
            Event {
                subject: Some(terrain),
                source: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                source_team_id: Some(1),
                target: None,
                payload: EventPayload::TerrainCreated {
                    team_id: Some(1),
                    terrain_type: TerrainType::Oil,
                    position: QVec3 { x: 8, y: 0, z: 12 },
                    radius: 20_i64 << 32,
                },
            },
            Event {
                subject: Some(terrain),
                source: None,
                source_team_id: Some(1),
                target: None,
                payload: EventPayload::TerrainRemoved {
                    position: QVec3 { x: 8, y: 0, z: 12 },
                    reason: TerrainRemovedReason::RoundExpired,
                },
            },
            Event {
                subject: None,
                source: None,
                source_team_id: None,
                target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                payload: EventPayload::Healing { amount: 5 },
            },
        ],
    };
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let mut snapshot = state(75);
    let manifest = identities(&snapshot);
    snapshot.terrains.clear();
    writer.append_tick(snapshot, &events).unwrap();
    writer.finish(&test_settlement(), &manifest).unwrap();
    assert_eq!(McfrReader::open(&path).unwrap().events(1).unwrap(), events);

    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut bytes = Vec::new();
    archive
        .by_name("events.parquet")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    let batch = ParquetRecordBatchReaderBuilder::try_new(Bytes::from(bytes))
        .unwrap()
        .build()
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert!(batch.column_by_name("source").unwrap().is_valid(0));
    assert!(batch.column_by_name("source").unwrap().is_null(2));
}

#[test]
fn fleeting_parent_fire_igniting_surviving_fire_round_trips_and_lifecycle_errors_fail() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fleeting-fire-chain.mcfr");
    let parent = ObjectRef::new(ObjectKind::Terrain, 1);
    let child = ObjectRef::new(ObjectKind::Terrain, 2);
    let fire_state = |terrain_id, position, limit: Option<i32>| TerrainState {
        terrain_id,
        team_id: Some(1),
        terrain_type: TerrainType::Fire,
        position,
        radius: 40_i64 << 32,
        grid: None,
        remaining_rounds: None,
        logic_lifetime: limit.map(|limit| TerrainLogicLifetime { elapsed: 0, limit }),
        applications: Vec::new(),
    };
    let events = TransitionEvents {
        events: vec![
            Event {
                subject: Some(parent),
                source: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                source_team_id: Some(1),
                target: None,
                payload: EventPayload::TerrainCreated {
                    team_id: Some(1),
                    terrain_type: TerrainType::Fire,
                    position: QVec3 { x: 8, y: 0, z: 12 },
                    radius: 40_i64 << 32,
                },
            },
            Event {
                subject: Some(child),
                source: Some(parent),
                source_team_id: Some(1),
                target: None,
                payload: EventPayload::TerrainCreated {
                    team_id: Some(1),
                    terrain_type: TerrainType::Fire,
                    position: QVec3 { x: 16, y: 0, z: 24 },
                    radius: 40_i64 << 32,
                },
            },
            Event {
                subject: Some(parent),
                source: None,
                source_team_id: None,
                target: None,
                payload: EventPayload::TerrainRemoved {
                    position: QVec3 { x: 8, y: 0, z: 12 },
                    reason: TerrainRemovedReason::GridDepleted,
                },
            },
        ],
    };
    let mut snapshot = state(75);
    snapshot.terrains = vec![fire_state(2, QVec3 { x: 16, y: 0, z: 24 }, Some(700))];
    let mut manifest = identities(&state(75));
    manifest.terrains = vec![
        TerrainIdentity {
            terrain_id: 1,
            team_id: Some(1),
            terrain_type: TerrainType::Fire,
            origin: TerrainOrigin::Unit {
                owner: ObjectRef::new(ObjectKind::Unit, 2),
            },
        },
        TerrainIdentity {
            terrain_id: 2,
            team_id: Some(1),
            terrain_type: TerrainType::Fire,
            origin: TerrainOrigin::IgnitedOil {
                ignited_by: parent,
                oil_origin: mechcore_mcfr::OilOrigin::Unit {
                    owner: ObjectRef::new(ObjectKind::Unit, 2),
                },
            },
        },
    ];
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(snapshot.clone(), &events).unwrap();
    writer.finish(&test_settlement(), &manifest).unwrap();
    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(reader.events(1).unwrap(), events);
    assert_eq!(reader.identities().terrains, manifest.terrains);

    // A terrain removed on a tick must not remain present in that tick's snapshot.
    let mut bad_snapshot = snapshot;
    bad_snapshot
        .terrains
        .insert(0, fire_state(1, QVec3 { x: 8, y: 0, z: 12 }, None));
    let mut bad_writer =
        McfrWriter::in_memory(Producer::Game, game_build(), &context(), &layout()).unwrap();
    bad_writer.append_tick(bad_snapshot, &events).unwrap();
    assert!(
        bad_writer
            .finish_in_memory(test_settlement(), manifest)
            .is_err()
    );
}

#[test]
fn writer_rejects_inconsistent_shield_active_order() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-shield.mcfr");
    let mut invalid = state(100);
    invalid.shields[0].active_order = None;
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    assert!(
        writer
            .append_tick(invalid, &TransitionEvents { events: Vec::new() })
            .is_err()
    );
    assert!(!path.exists());
}

#[test]
fn writer_rejects_non_shield_projectile_containment_reference() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-projectile-shield-ref.mcfr");
    let mut invalid = state(100);
    invalid.projectiles.push(mechcore_mcfr::ProjectileState {
        projectile_id: 1,
        team_id: 1,
        owner: Some(ObjectRef::new(ObjectKind::Unit, 1)),
        position: QVec3 { x: 0, y: 0, z: 0 },
        target: None,
        cached_target_position: QVec3 { x: 0, y: 0, z: 0 },
        cached_target_radius: 0,
        move_range: 140 << 32,
        life: GaugeI32 {
            current: 1,
            maximum: 1,
        },
        spawn_containing_shields: vec![ObjectRef::new(ObjectKind::Building, 1)],
    });
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    assert!(
        writer
            .append_tick(invalid, &TransitionEvents { events: Vec::new() })
            .is_err()
    );
    assert!(!path.exists());
}

#[test]
fn instrument_channels_ride_in_the_recording_outside_the_hash() {
    let directory = tempfile::tempdir().unwrap();
    let plain = write_fight(
        &directory.path().join("plain.mcfr"),
        state(75),
        &damage_events(),
    );

    let path = directory.path().join("instrumented.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    let refs = TargetRefs {
        unit: ObjectRef::new(ObjectKind::Unit, 1),
        mech_lock_target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
        normal_skill_fields_available: true,
        skill_lock_target: None,
        skill_attack_target: Some(ObjectRef::new(ObjectKind::Building, 1)),
        skill_state: Some("SkillAttackState".into()),
        skill_attack_phase: Some("attacking".into()),
        skill_is_idle: Some(false),
    };
    writer
        .append_instrument(std::slice::from_ref(&refs))
        .unwrap();
    let check = SkillAttackableCheck {
        invocation_ordinal: 7,
        source_actor: ObjectRef::new(ObjectKind::Unit, 1),
        skill_slot: Some(2),
        is_attacking_check: true,
        before: CheckedSkill {
            lock_target: None,
            attack_target: None,
            skill_state: None,
            skill_attack_phase: None,
            attack_time: None,
            attack_interval: None,
            perform_count: None,
        },
        after: CheckedSkill {
            lock_target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
            attack_target: None,
            skill_state: Some("SkillPrepareState".into()),
            skill_attack_phase: None,
            attack_time: None,
            attack_interval: None,
            perform_count: None,
        },
        check_return: true,
    };
    writer
        .append_instrument(std::slice::from_ref(&check))
        .unwrap();
    // Asked for and never filled: the channel is published empty.
    writer.append_instrument::<TargetSearch>(&[]).unwrap();
    assert_eq!(
        writer
            .finish(&test_settlement(), &identities(&state(75)))
            .unwrap(),
        plain
    );

    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(
        reader.instrument_channels().collect::<Vec<_>>(),
        ["skill_attackable_checker", "target_refs", "target_search"]
    );
    assert_eq!(
        reader.instrument::<TargetRefs>().unwrap(),
        Some(vec![(1, refs)])
    );
    assert_eq!(
        reader.instrument::<SkillAttackableCheck>().unwrap(),
        Some(vec![(1, check)])
    );
    assert_eq!(
        reader.instrument::<TargetSearch>().unwrap(),
        Some(Vec::new())
    );
    let plain = McfrReader::open(directory.path().join("plain.mcfr")).unwrap();
    assert_eq!(plain.instrument::<TargetRefs>().unwrap(), None);
}

/// A pose row carries floats, an optional transition and a list of clips,
/// and reads back as written.
/// A reach row carries two positions and reads back as written.
#[test]
fn projectile_reach_rows_read_back() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("reach.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    let reach = ProjectileReach {
        projectile: ObjectRef::new(ObjectKind::Projectile, 2925),
        owner: Some(ObjectRef::new(ObjectKind::Unit, 82)),
        move_range_raw: 137 << 32,
        max_move_raw: 140 << 32,
        transform_position: QVec3 {
            x: 38 << 32,
            y: 0,
            z: -99 << 32,
        },
        radius_raw: 3 << 32,
        position: QVec3 {
            x: 179 << 32,
            y: 0,
            z: -74 << 32,
        },
        in_range: false,
    };
    writer
        .append_instrument(std::slice::from_ref(&reach))
        .unwrap();
    writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();
    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(
        reader.instrument_channels().collect::<Vec<_>>(),
        ["projectile_reach"]
    );
    assert_eq!(
        reader.instrument::<ProjectileReach>().unwrap(),
        Some(vec![(1, reach)])
    );
}

/// An experience search row carries two lists of formations and reads back
/// as written.
#[test]
fn exp_range_rows_read_back() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("exp.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    let range = ExpRange {
        target: Some(ObjectRef::new(ObjectKind::Unit, 129)),
        before: vec![],
        added: vec![17, 18],
    };
    writer
        .append_instrument(std::slice::from_ref(&range))
        .unwrap();
    writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();
    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(
        reader.instrument_channels().collect::<Vec<_>>(),
        ["exp_range"]
    );
    assert_eq!(
        reader.instrument::<ExpRange>().unwrap(),
        Some(vec![(1, range)])
    );
}

#[test]
fn unit_pose_rows_read_back_with_their_clips() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("posed.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    // A model's two layers, one in transition and blending two clips.
    let poses = vec![
        UnitPose {
            unit: ObjectRef::new(ObjectKind::Unit, 1),
            layer: 0,
            layer_name: "Base Layer".into(),
            layer_weight: 1.0,
            state: 1_432_961_145,
            state_name: 2_081_823_275,
            normalized_time: 1.25,
            state_length: 0.85,
            state_speed: 1.176,
            next_state: Some(-7),
            clips: vec![
                PoseClip {
                    name: "Rhinoceros_FiringAL".into(),
                    weight: 0.75,
                },
                PoseClip {
                    name: "Rhinoceros_Walk".into(),
                    weight: 0.25,
                },
            ],
            animator_speed: 1.0,
        },
        UnitPose {
            unit: ObjectRef::new(ObjectKind::Unit, 1),
            layer: 1,
            layer_name: "AttackMove".into(),
            layer_weight: 0.0,
            state: 3,
            state_name: 4,
            normalized_time: 0.0,
            state_length: 1.067,
            state_speed: 1.0,
            next_state: None,
            clips: Vec::new(),
            animator_speed: 1.0,
        },
    ];
    writer.append_instrument(&poses).unwrap();
    writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();
    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(
        reader.instrument_channels().collect::<Vec<_>>(),
        ["unit_pose"]
    );
    assert_eq!(
        reader.instrument::<UnitPose>().unwrap(),
        Some(poses.into_iter().map(|pose| (1, pose)).collect())
    );
}

#[test]
fn rvo_channels_round_trip_with_their_nulls_and_kinds() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rvo.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    let agent = ObjectRef::new(ObjectKind::Unit, 1);
    let at = |x, y| RvoVec { x, y };
    let solve = RvoSolve {
        agent,
        exit: RvoExit::Avoided,
        position: at(1 << 40, 2 << 40),
        elevation_raw: 1 << 32,
        height_raw: 0,
        current_velocity: at(0, 0),
        desired_velocity: at(-3, 1 << 34),
        desired_target: at(5, 6),
        desired_speed_raw: 1 << 34,
        max_speed_raw: 1 << 34,
        radius_outer_raw: 2 << 32,
        radius_inner_raw: 3 << 31,
        size: 0,
        priority_raw: 8_589_934,
        layer: 16,
        collides_with: 2_147_483_632,
        group: 0,
        ignore_same_group: false,
        team_id: 0,
        team_radius_raw: 0,
        max_neighbours: 20,
        neighbour_count: 2,
        biased_velocity: Some(at(-2, 1 << 34)),
        biased_target: Some(at(5, 7)),
        first_trace_point: Some(at(1, 2)),
        first_trace_score_raw: Some(-40),
        second_trace_point: Some(at(3, 4)),
        second_trace_score_raw: Some(900),
        output_target: Some(at(1 << 40, (2 << 40) + 2)),
        output_speed_raw: Some(1 << 33),
    };
    let neighbours = [
        RvoNeighbour {
            agent,
            slot: 0,
            neighbour: Some(ObjectRef::new(ObjectKind::Building, 3)),
            distance_sq_raw: 1 << 36,
            kind: RvoNeighbourKind::Opponent,
            vo: Some(0),
            radius_raw: Some(1 << 30),
            colliding: Some(false),
            penetration_raw: Some(0),
            weight_raw: Some(12),
        },
        // A map object the recording does not hold makes no VO here.
        RvoNeighbour {
            agent,
            slot: 1,
            neighbour: None,
            distance_sq_raw: 1 << 38,
            kind: RvoNeighbourKind::IgnoredSameGroup,
            vo: None,
            radius_raw: None,
            colliding: None,
            penetration_raw: None,
            weight_raw: None,
        },
    ];
    writer
        .append_instrument(std::slice::from_ref(&solve))
        .unwrap();
    writer.append_instrument(&neighbours).unwrap();
    writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();

    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(
        reader.instrument::<RvoSolve>().unwrap(),
        Some(vec![(1, solve)])
    );
    assert_eq!(
        reader.instrument::<RvoNeighbour>().unwrap(),
        Some(neighbours.into_iter().map(|row| (1, row)).collect())
    );
    assert_eq!(reader.instrument::<RvoVo>().unwrap(), None);
}

#[test]
fn target_channels_round_trip_with_unseen_terms() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("targets.mcfr");
    let mut writer =
        McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    writer.append_tick(state(75), &damage_events()).unwrap();
    let search = TargetSearch {
        search: 0,
        source: Some(ObjectRef::new(ObjectKind::Unit, 1)),
        skill_slot: Some(0),
        path: TargetSearchPath::SelectJob,
        candidates: 60,
        target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
        nearest: None,
    };
    let candidate = TargetCandidate {
        search: 0,
        rank: 0,
        candidate: Some(ObjectRef::new(ObjectKind::Unit, 2)),
        score_raw: -7,
        distance_raw: None,
        distance_score_raw: None,
        angle_raw: None,
        angle_score_raw: None,
        is_left_side: None,
        max_attack_range_raw: None,
        source_rotation_raw: None,
        min_rotation_raw: None,
        max_rotation_raw: None,
    };
    writer
        .append_instrument(std::slice::from_ref(&search))
        .unwrap();
    writer
        .append_instrument(std::slice::from_ref(&candidate))
        .unwrap();
    writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();

    let reader = McfrReader::open(&path).unwrap();
    assert_eq!(
        reader.instrument::<TargetSearch>().unwrap(),
        Some(vec![(1, search)])
    );
    assert_eq!(
        reader.instrument::<TargetCandidate>().unwrap(),
        Some(vec![(1, candidate)])
    );
}

fn unit_buffs() -> Vec<BuffState> {
    vec![
        BuffState {
            data: BuffDataRef {
                kind: BuffDataKind::Buff,
                id: 8005,
            },
            source: Some(ObjectRef::new(ObjectKind::Unit, 1)),
            source_team: 0,
            elapsed: 30,
            duration: i32::MAX,
            step: 10,
            stacks: 2,
        },
        BuffState {
            data: BuffDataRef {
                kind: BuffDataKind::Technology,
                id: 1101,
            },
            source: None,
            source_team: 1,
            elapsed: 0,
            duration: 20,
            step: 0,
            stacks: 0,
        },
    ]
}

fn write_fight(
    path: &std::path::Path,
    snapshot: WorldSnapshot,
    events: &TransitionEvents,
) -> Hashes {
    let mut writer =
        McfrWriter::create(path, Producer::Game, game_build(), &context(), &layout()).unwrap();
    let identities = identities(&snapshot);
    writer.append_tick(snapshot, events).unwrap();
    writer.finish(&test_settlement(), &identities).unwrap()
}

fn hash_tick(context: &DurableContext, state: WorldSnapshot, events: &TransitionEvents) -> Hashes {
    let mut writer = McfrWriter::hash_only(context).unwrap();
    writer.append_tick(state, events).unwrap();
    writer
        .finish(&test_settlement(), &Identities::default())
        .unwrap()
}

fn context() -> DurableContext {
    DurableContext {
        logic_step: Rational {
            numerator: 1,
            denominator: 10,
        },
        time_units_per_second: 10,
        combat_round: 1,
        match_seed: 42,
    }
}

fn state(enemy_life: i32) -> WorldSnapshot {
    WorldSnapshot {
        live_units: vec![unit(1, 0, 0, 100, true), unit(2, 1, 100, enemy_life, false)],
        // A third unit waits to be reborn where its pilot flies.
        rebirths: vec![RebirthState {
            unit_id: 3,
            team_id: 1,
            action: RebirthAction::Rebirthing,
            duration: 30,
            elapsed: 21,
            follow_target: Some(2),
            position: QVec3 {
                x: -40 << 32,
                y: 70 << 32,
                z: 12,
            },
        }],
        projectiles: Vec::new(),
        buildings: vec![BuildingState {
            building_id: 1,
            team_id: 1,
            building_type_id: 7,
            position: QVec3 { x: -10, y: 4, z: 2 },
            bounds_width: 12,
            bounds_height: 8,
            life: GaugeI32 {
                current: 50,
                maximum: 60,
            },
            available: true,
            targetable: false,
            collision_enabled: true,
            skill: None,
        }],
        shields: vec![ShieldState {
            controller: None,
            shield_id: 1,
            team_id: 0,
            source_kind: ShieldSourceKind::Contraption,
            owner: None,
            position: QVec3 { x: 4, y: 5, z: 6 },
            radius: 70_i64 << 32,
            energy: GaugeI32 {
                current: 2_000,
                maximum: 2_000,
            },
            round_policy: ShieldRoundPolicy::ResetToMax,
            active: true,
            active_order: Some(0),
        }],
        terrains: vec![TerrainState {
            terrain_id: 1,
            team_id: Some(1),
            terrain_type: TerrainType::Oil,
            position: QVec3 { x: 8, y: 0, z: 12 },
            radius: 20_i64 << 32,
            grid: Some(TerrainGridState {
                origin_x: 1,
                origin_y: 2,
                size_x: 2,
                size_y: 2,
                rows: vec![0b01, 0b11],
            }),
            remaining_rounds: Some(1),
            logic_lifetime: Some(TerrainLogicLifetime {
                elapsed: 2,
                limit: 10,
            }),
            applications: vec![TerrainApplicationState {
                unit_id: 2,
                periodic_clock: Some(TerrainEffectClock {
                    elapsed: 1,
                    duration: 3,
                }),
            }],
        }],
        statistics: (0..=1)
            .map(|team_id| DamageStatistics {
                damage: 0,
                damage_real: 0,
                kills: 0,
                damage_taken: 0,
                recorder: RecorderKind::Formation,
                recorder_id: u64::from(team_id) + 1,
                team_id,
            })
            .collect(),
        formations: test_settlement().formations,
    }
}

fn unit(id: u64, team: u32, x: i64, life: i32, with_secondary: bool) -> LiveUnitState {
    let skill_count: u16 = if with_secondary { 2 } else { 1 };
    LiveUnitState {
        production_lines: Vec::new(),
        unit_id: id,
        team_id: team,
        original_team_id: team,
        formation_id: Some(id),
        unit_type_id: unit_type(team),
        domain: Domain::Ground,
        position: QVec3 { x, y: 0, z: 0 },
        body_rotation: 0,
        turret_rotation: Some(7 << 32),
        velocity: QPlanar { x: 0, z: 0 },
        motion_state: MotionState::Idle,
        mech_lock_target: None,
        collision_radius: 5,
        life: GaugeI32 {
            current: life,
            maximum: 100,
        },
        active: true,
        targetable: true,
        visibility: Visibility::Normal,
        buffs: unit_buffs(),
        personal_shield: PersonalShieldState {
            active: false,
            enabled: false,
            energy: GaugeI32 {
                current: 0,
                maximum: 0,
            },
        },
        move_speed: 8 << 32,
        // The first unit has been reborn once; the second never was.
        rebirth_count: u32::from(id == 1),
        siege_elapsed: None,
        // The main skill attacks; a secondary one is switched off, which
        // keeps its slot and nothing else.
        skills: (0..skill_count)
            .map(|skill_slot| SkillState {
                skill_slot,
                enabled: (skill_slot == 0).then(|| EnabledSkill {
                    lock_target: Some(ObjectRef::new(ObjectKind::Unit, 3 - id)),
                    attack_target: Some(ObjectRef::new(ObjectKind::Unit, 3 - id)),
                    state: SkillMachineState::Attack,
                    attack_phase: Some(AttackPhase::Before),
                    attack_time: 1,
                    current_attack_interval: 62,
                    attack_count: 0,
                    perform_count: 0,
                    attack_range: 140 << 32,
                    splash_range: 0,
                    attack_damage: 2329,
                    weapons: vec![WeaponState {
                        weapon_index: 0,
                        pose: Some(QPose {
                            position: QVec3 {
                                x,
                                y: 3 << 32,
                                z: 0,
                            },
                            rotation: 5 << 32,
                        }),
                    }],
                }),
            })
            .collect(),
        // A control beam of unit 1 is turning unit 2.
        control: (id == 2).then(|| ControlState {
            progress: 600,
            sources: vec![ObjectRef::new(ObjectKind::Unit, 1)],
        }),
    }
}

fn damage_events() -> TransitionEvents {
    TransitionEvents {
        events: vec![Event {
            subject: None,
            source: Some(ObjectRef::new(ObjectKind::Unit, 1)),
            source_team_id: Some(0),
            target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
            payload: EventPayload::Damage {
                amount: 25,
                skill_slot: Some(0),
            },
        }],
    }
}

fn test_settlement() -> mechcore_mcfr::Settlement {
    mechcore_mcfr::Settlement {
        formations: (0..=1)
            .map(|team_id| FormationState {
                formation_id: u64::from(team_id) + 1,
                team_id,
                experience: 0,
                max_experience: 1150_i64 << 32,
            })
            .collect(),
        teams: vec![
            mechcore_mcfr::TeamSettlement {
                retained_contraptions: Vec::new(),
                score: 0,
                team_id: 0,
            },
            mechcore_mcfr::TeamSettlement {
                retained_contraptions: Vec::new(),
                score: 0,
                team_id: 1,
            },
        ],
    }
}

#[test]
fn settlement_is_hashed_without_changing_or_appending_a_tick() {
    let directory = tempfile::tempdir().unwrap();
    let mut readers = Vec::new();
    for (name, score, retained) in [("a", 0, vec![]), ("b", 200, vec![]), ("c", 200, vec![2, 7])] {
        let path = directory.path().join(format!("{name}.mcfr"));
        let mut writer =
            McfrWriter::create(&path, Producer::Game, game_build(), &context(), &layout()).unwrap();
        writer.append_tick(state(75), &damage_events()).unwrap();
        let mut settlement = test_settlement();
        settlement.teams[0].score = score;
        settlement.teams[0].retained_contraptions = retained;
        writer.finish(&settlement, &identities(&state(75))).unwrap();
        readers.push(McfrReader::open(path).unwrap());
    }
    assert_eq!(readers[0].tick_count(), 1);
    assert_eq!(readers[0].first_divergence(&readers[1]).unwrap(), None);
    assert_ne!(readers[0].hashes(), readers[1].hashes());
    assert_eq!(readers[1].settlement().teams[0].score, 200);
    assert_eq!(readers[1].first_divergence(&readers[2]).unwrap(), None);
    assert_ne!(readers[1].hashes(), readers[2].hashes());
    assert_eq!(
        readers[2].settlement().teams[0].retained_contraptions,
        vec![2, 7]
    );
}

#[test]
fn incomplete_and_fractional_settlement_are_refused() {
    let mut settlement = test_settlement();
    settlement.teams.pop();
    assert!(settlement.validate().is_err());
    settlement = test_settlement();
    settlement.formations[0].experience = (1_i64 << 32) + 1;
    assert!(settlement.validate().is_err());
    settlement.formations[0].experience = 200_i64 << 32;
    assert!(settlement.validate().is_ok());
    settlement.formations.push(settlement.formations[0]);
    assert!(settlement.validate().is_err());
}

#[test]
fn first_tick_creations_follow_deployment_and_keep_creation_order_for_ties() {
    let mut snapshot = state(75);
    let mut events = Vec::new();
    // 4 and 5 wait to join, 6 and 7 join at exactly the same position.
    for id in [5, 7, 4, 6] {
        let mut created = snapshot.live_units[0].clone();
        created.unit_id = id;
        created.formation_id = None;
        created.position.z -= 3;
        events.push(Event {
            subject: Some(ObjectRef::new(ObjectKind::Unit, id)),
            source: Some(ObjectRef::new(ObjectKind::Unit, 1)),
            source_team_id: Some(0),
            target: None,
            payload: EventPayload::UnitCreated {
                position: created.position,
                team_id: 0,
                unit_type_id: created.unit_type_id,
            },
        });
        if id >= 6 {
            snapshot.live_units.push(created);
        }
    }
    snapshot.canonicalize();
    snapshot.rebirths[0].follow_target = Some(7);
    let mut numbering = mechcore_mcfr::UnitNumbering::of_first_snapshot(&snapshot, &events);
    let original = snapshot.clone();
    numbering.apply(&mut snapshot, &mut events);
    assert_eq!(snapshot.formations, test_settlement().formations);
    assert_eq!(snapshot.live_units[0].formation_id, Some(1));
    assert_eq!(snapshot.live_units[1].formation_id, Some(2));
    assert_eq!(snapshot.live_units[2].formation_id, None);
    assert_eq!(snapshot.rebirths[0].follow_target, Some(4));
    assert_eq!(
        events
            .iter()
            .map(|event| event.subject.unwrap().id)
            .collect::<Vec<_>>(),
        [6, 4, 7, 5]
    );
    numbering.number_new_units(&original, &[]);
    assert_eq!([7, 6, 5, 4].map(|id| numbering.unit(id)), [4, 5, 6, 7]);
}

#[test]
fn production_clock_roundtrip_and_hash_witness() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("production.mcfr");
    let mut snapshot = state(100);
    snapshot.live_units[0].production_lines = vec![mechcore_mcfr::ProductionLineState {
        interval_time_counter: 219,
        source_id: 1_306_002,
    }];
    write_fight(
        &path,
        snapshot.clone(),
        &TransitionEvents { events: Vec::new() },
    );
    assert_eq!(McfrReader::open(&path).unwrap().state(1).unwrap(), snapshot);
    let original = hash_tick(
        &context(),
        snapshot.clone(),
        &TransitionEvents { events: Vec::new() },
    );
    snapshot.live_units[0].production_lines[0].interval_time_counter += 1;
    assert_ne!(
        original,
        hash_tick(
            &context(),
            snapshot.clone(),
            &TransitionEvents { events: Vec::new() }
        )
    );
    let duplicate = snapshot.live_units[0].production_lines[0].clone();
    snapshot.live_units[0].production_lines.push(duplicate);
    assert!(snapshot.object_keys().is_err());
}

#[test]
fn settlement_requires_unambiguous_deployment_indices() {
    let mut settlement = test_settlement();
    for indices in [vec![-1], vec![2, 2], vec![7, 2]] {
        settlement.teams[0].retained_contraptions = indices;
        assert!(settlement.validate().is_err());
    }
    let mut encoded = serde_json::to_value(test_settlement()).unwrap();
    encoded["teams"][0]
        .as_object_mut()
        .unwrap()
        .remove("retained_contraptions");
    assert!(serde_json::from_value::<mechcore_mcfr::Settlement>(encoded).is_err());
}
