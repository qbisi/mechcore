use std::{
    io::{Read, Write},
    path::Path,
};

use bytes::Bytes;
use std::sync::{Arc, OnceLock};

use mechcore_document::{CompiledRules, Layout};
use mechcore_mcfr::{
    AttackPhase, BuffDataKind, BuffDataRef, BuffState, BuildingIdentity, BuildingKind,
    BuildingSkill, BuildingState, BuildingWeapon, ControlState, DamageStatistics, Domain,
    DurableContext, EnabledSkill, Event, EventPayload, FormationIdentity, FormationState, GaugeI32,
    HASH_PROFILE, Hashes, Identities, LiveUnitState, MCFR_FORMAT, McfrReader, McfrWriter,
    MissileIdentity, MotionState, ObjectKind, ObjectRef, PersonalShieldState, Producer,
    ProjectileState, QPlanar, QPose, QVec3, Rational, RebirthAction, RebirthState, RecorderKind,
    ShieldControllerState, ShieldDestroyedReason, ShieldIdentity, ShieldOrigin, ShieldRoundPolicy,
    ShieldSourceKind, ShieldState, SkillMachineState, SkillState, TerrainApplicationState,
    TerrainEffectClock, TerrainGridState, TerrainIdentity, TerrainLogicLifetime, TerrainOrigin,
    TerrainRemovedReason, TerrainState, TerrainType, TransitionEvents, UnitIdentity, UnitOrigin,
    Visibility, WeaponState, WorldSnapshot,
};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde_json::json;

fn ref_catalog() -> &'static Arc<CompiledRules> {
    static CATALOG: OnceLock<Arc<CompiledRules>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        mechcore_modpack::testing::sandbox_pack()
            .try_compiled_rules()
            .expect("sandbox pack compiles")
    })
}

fn game_build() -> &'static str {
    ref_catalog().build_or_empty()
}

fn layout() -> Layout {
    let mut parsed = mechcore_document::parse_layout_yaml_with(
        ref_catalog(),
        br"kind: layout
seed: 42
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}}
    contraptions:
    - {name: shield, index: 2, position: {x: 5, y: -95}}
    - {name: shield, index: 7, position: {x: -105, y: -95}}
  north:
    team: red
    units:
    - {name: gunship, index: 0, position: {x: 0, y: -55}}
",
    )
    .unwrap();
    parsed.map = Some(ref_catalog().default_physical_map().to_owned());
    parsed
}

fn unit_type(team: u32) -> u32 {
    let name = if team == 0 { "sniper" } else { "gunship" };
    u32::try_from(ref_catalog().unit_id_from_type(name).unwrap()).unwrap()
}

fn identities(snapshot: &WorldSnapshot) -> Identities {
    let mut identities = Identities::default();
    for (team_id, name) in [(0, "sniper"), (1, "gunship")] {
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

    let reader = McfrReader::open_with(&path, ref_catalog()).unwrap();
    assert_eq!(MCFR_FORMAT, "0.31.0");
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
    assert_eq!(reader.state(0).unwrap(), initial_state_for(&final_state));
    assert_eq!(
        reader.events(0).unwrap(),
        TransitionEvents { events: Vec::new() }
    );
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
        mechcore_document::canonical_layout_json_with(ref_catalog(), &layout()).unwrap()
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
        } else if name == "events.parquet" {
            assert_eq!(builder.schema().fields().len(), 25);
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
    let create =
        || McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout());
    let mut writer = create().unwrap();
    let tick1 = state(75);
    writer
        .append_tick(initial_state_for(&tick1), &empty_events())
        .unwrap();
    writer.append_tick(tick1, &damage_events()).unwrap();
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
        assert!(McfrReader::open_with(&malformed, ref_catalog()).is_err());
        assert!(McfrReader::published(&malformed).is_err());
        assert!(mechcore_mcfr::McfrTables::open_with(&malformed, ref_catalog()).is_err());
    }
}

#[test]
fn invalid_meta_is_reported_before_invalid_parquet() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("original.mcfr");
    write_fight(&source, state(75), &damage_events());
    let corrupt = directory.path().join("bad-header.mcfr");
    rewrite_archive(&source, &corrupt, |entries| {
        let meta_entry = entries
            .iter_mut()
            .find(|(name, _)| name == "meta.json")
            .unwrap();
        let mut meta: serde_json::Value = serde_json::from_slice(&meta_entry.1).unwrap();
        meta["hash_profile"] = json!("unsupported");
        meta.sort_all_objects();
        meta_entry.1 = serde_json::to_vec(&meta).unwrap();
        let ticks_entry = entries
            .iter_mut()
            .find(|(name, _)| name == "ticks.parquet")
            .unwrap();
        ticks_entry.1 = b"invalid parquet".to_vec();
    });
    for error in [
        McfrReader::open_with(&corrupt, ref_catalog())
            .err()
            .unwrap(),
        McfrReader::published(&corrupt).unwrap_err(),
        mechcore_mcfr::McfrTables::open_with(&corrupt, ref_catalog())
            .err()
            .unwrap(),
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
    let tables = mechcore_mcfr::McfrTables::open_with(&corrupt, ref_catalog()).unwrap();
    assert_eq!(tables.batches("ticks").unwrap()[0].num_rows(), 2);
    assert!(tables.batches("units").is_err());
    assert!(McfrReader::open_with(&corrupt, ref_catalog()).is_err());
}

#[test]
fn reader_open_rejects_archive_with_unexpected_sidecar_member() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("original.mcfr");
    write_fight(&source, state(75), &damage_events());
    let with_extra = directory.path().join("with-sidecar.mcfr");
    rewrite_archive(&source, &with_extra, |entries| {
        entries.push(("instrument/foo.parquet".to_owned(), b"PAR1PAR1".to_vec()));
    });
    for error in [
        McfrReader::open_with(&with_extra, ref_catalog())
            .err()
            .unwrap(),
        McfrReader::published(&with_extra).unwrap_err(),
        mechcore_mcfr::McfrTables::open_with(&with_extra, ref_catalog())
            .err()
            .unwrap(),
    ] {
        assert!(
            error
                .to_string()
                .contains("unexpected, missing or unordered MCFR members"),
            "{error}"
        );
    }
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

    let original = McfrReader::open_with(original_path, ref_catalog()).unwrap();
    let changed = McfrReader::open_with(changed_path, ref_catalog()).unwrap();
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
fn hash_only_timeline_matches_published_mcfr_hashes() {
    let directory = tempfile::tempdir().unwrap();
    let final_state = state(75);
    let events = damage_events();
    let hashes = hash_tick(final_state.clone(), &events);
    let path = directory.path().join("fight.mcfr");
    let published = write_fight(&path, final_state, &events);
    assert_eq!(hashes, published);
}

#[test]
fn producer_does_not_change_the_result_hash() {
    let directory = tempfile::tempdir().unwrap();
    let published = write_fight(
        &directory.path().join("fight.mcfr"),
        state(75),
        &damage_events(),
    );
    let temp = tempfile::tempdir().unwrap();
    let mut writer = McfrWriter::create_with(
        temp.path().join("fight.mcfr"),
        Producer::Simulator,
        ref_catalog(),
        &context(),
        &layout(),
    )
    .unwrap();
    let tick1 = state(75);
    writer
        .append_tick(initial_state_for(&tick1), &empty_events())
        .unwrap();
    writer.append_tick(tick1, &damage_events()).unwrap();
    let simulated = writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();
    assert_eq!(simulated, published);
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
    assert_eq!(
        McfrReader::open_with(path, ref_catalog())
            .unwrap()
            .state(1)
            .unwrap(),
        snapshot
    );
    for mutate in [
        |controller: &mut ShieldControllerState| controller.enabled = true,
        |controller: &mut ShieldControllerState| controller.energy_record -= 1,
        |controller: &mut ShieldControllerState| controller.recover_due_tick = None,
    ] {
        let mut changed = snapshot.clone();
        mutate(changed.shields[0].controller.as_mut().unwrap());
        assert_ne!(
            hash_tick(changed, &events).result_hash,
            baseline.result_hash
        );
    }
}

/// The hash of this fixture moves only with the definition, which is the
/// profile: a change here changes every pinned hash in the repository.
#[test]
fn the_result_hash_is_golden() {
    let mut snapshot = state(75);
    snapshot.live_units[0].unit_type_id = 2;
    snapshot.live_units[1].unit_type_id = 16;
    let mut initial = initial_state_for(&snapshot);
    // Keep every field self-contained rather than inheriting packs/reference synthesized IDs.
    for unit in &mut initial.live_units {
        if unit.unit_id == 3 {
            unit.unit_type_id = 5;
        }
    }
    let hashes = hash_pair(initial, snapshot, &damage_events());
    assert_eq!(
        hashes.result_hash,
        "b62223353755e47dc776161aa1f88909b47e1d0802e305f4800e5982a917f80c"
    );
}

#[test]
fn tick_0_invariants_and_divergence_are_enforced() {
    let directory = tempfile::tempdir().unwrap();
    let base = state(75);
    let ids = identities(&base);
    let initial = initial_state_for(&base);

    // Non-empty E(0) fails closed.
    let temp = tempfile::tempdir().unwrap();
    let mut writer = McfrWriter::create_with(
        temp.path().join("validation.mcfr"),
        Producer::Game,
        ref_catalog(),
        &context(),
        &layout(),
    )
    .unwrap();
    assert!(
        writer
            .append_tick(initial.clone(), &damage_events())
            .is_err()
    );

    // Non-empty rebirths at tick 0 fails closed.
    let mut with_rebirth = initial.clone();
    with_rebirth.rebirths.push(base.rebirths[0]);
    let temp = tempfile::tempdir().unwrap();
    let mut writer = McfrWriter::create_with(
        temp.path().join("validation.mcfr"),
        Producer::Game,
        ref_catalog(),
        &context(),
        &layout(),
    )
    .unwrap();
    assert!(writer.append_tick(with_rebirth, &empty_events()).is_err());

    // Missing deployed unit at tick 0 fails validation at finish.
    let mut missing_unit = initial.clone();
    missing_unit.live_units.pop();
    let temp = tempfile::tempdir().unwrap();
    let mut writer = McfrWriter::create_with(
        temp.path().join("fight.mcfr"),
        Producer::Game,
        ref_catalog(),
        &context(),
        &layout(),
    )
    .unwrap();
    writer.append_tick(missing_unit, &empty_events()).unwrap();
    writer.append_tick(base.clone(), &damage_events()).unwrap();
    assert!(writer.finish(&test_settlement(), &ids).is_err());

    // Unordered deployed units at tick 0 fail validation at finish.
    let mut unsorted_pos = initial.clone();
    unsorted_pos.live_units[1].position.x = 500;
    unsorted_pos.live_units[2].position.x = 100;
    let temp = tempfile::tempdir().unwrap();
    let mut writer = McfrWriter::create_with(
        temp.path().join("fight.mcfr"),
        Producer::Game,
        ref_catalog(),
        &context(),
        &layout(),
    )
    .unwrap();
    writer.append_tick(unsorted_pos, &empty_events()).unwrap();
    writer.append_tick(base.clone(), &damage_events()).unwrap();
    assert!(writer.finish(&test_settlement(), &ids).is_err());

    // first_divergence reports Some(0) when S(0) differs even if S(1) matches.
    let left_path = directory.path().join("left.mcfr");
    let right_path = directory.path().join("right.mcfr");
    write_fight(&left_path, base.clone(), &damage_events());
    let mut mutated_s0 = initial;
    mutated_s0.live_units[0].body_rotation += 1;
    let mut writer = McfrWriter::create_with(
        &right_path,
        Producer::Game,
        ref_catalog(),
        &context(),
        &layout(),
    )
    .unwrap();
    writer.append_tick(mutated_s0, &empty_events()).unwrap();
    writer.append_tick(base, &damage_events()).unwrap();
    writer.finish(&test_settlement(), &ids).unwrap();

    let left = McfrReader::open_with(&left_path, ref_catalog()).unwrap();
    let right = McfrReader::open_with(&right_path, ref_catalog()).unwrap();
    assert_eq!(left.first_divergence(&right).unwrap(), Some(0));
    assert_eq!(left.tick(0).unwrap().tick, 0);
    assert_eq!(left.tick(0).unwrap().tick_hash, left.tick_hash(0).unwrap());
}

#[test]
fn profile_30_omits_only_the_four_default_fields() {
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
    use mechcore_mcfr::{SkillIdentity, UnitDeathReason};
    let mut layout = layout();
    let name = "orbital_strike";
    layout
        .blue_mut()
        .unwrap()
        .tactics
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
        skill_type_id: u32::try_from(ref_catalog().battle_skill_id(name).unwrap()).unwrap(),
        team_id: 0,
        trigger_tick: Some(1),
    });
    let unit_type_id = u32::try_from(ref_catalog().unit_id_from_type("brawler").unwrap()).unwrap();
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
        let temp = tempfile::tempdir().unwrap();
        let mut writer = McfrWriter::create_with(
            temp.path().join("fight.mcfr"),
            Producer::Game,
            ref_catalog(),
            &context(),
            &layout,
        )
        .unwrap();
        writer
            .append_tick(initial_state_for(&snapshot), &empty_events())
            .unwrap();
        writer.append_tick(snapshot.clone(), &events).unwrap();
        writer.finish(&test_settlement(), &manifest)
    };
    let valid = finish(ids.clone()).unwrap();
    let mut changed = ids.clone();
    changed.units.last_mut().unwrap().initial_max_life = Some(999);
    assert_eq!(finish(changed).unwrap(), valid);
    for invalid in [None, Some(0), Some(-1)] {
        let mut bad = ids.clone();
        bad.units.last_mut().unwrap().initial_max_life = invalid;
        assert!(finish(bad).is_err());
    }
    ids.shields[0].initial_max_energy = Some(1000);
    assert!(finish(ids).is_err());
}

#[test]
#[allow(clippy::too_many_lines)]
fn battle_skill_and_death_reasons_round_trip_in_their_own_namespaces() {
    use mechcore_document::{BattleSkillEntry, BattleSkillRelease, Position};
    use mechcore_mcfr::{BuildingDestroyedReason, SkillIdentity, UnitDeathReason};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("battle-skill.mcfr");
    let mut layout = layout();
    let name = "orbital_strike";
    layout
        .blue_mut()
        .unwrap()
        .tactics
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
        skill_type_id: u32::try_from(ref_catalog().battle_skill_id(name).unwrap()).unwrap(),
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
    let initial = initial_state_for(&snapshot);
    snapshot.buildings.clear();
    let mut writer =
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout).unwrap();
    writer.append_tick(initial, &empty_events()).unwrap();
    writer.append_tick(snapshot.clone(), &events).unwrap();
    let hashes = writer.finish(&test_settlement(), &manifest).unwrap();
    let reader = McfrReader::open_with(path, ref_catalog()).unwrap();
    assert_eq!(reader.events(1).unwrap(), events);
    assert_eq!(reader.identities(), &manifest);
    let mut changed = events.clone();
    changed.events[1].source = Some(ObjectRef::new(ObjectKind::Unit, 1));
    let combat = hash_tick(snapshot.clone(), &changed);
    changed.events[1].payload = EventPayload::UnitDied {
        position,
        reason: UnitDeathReason::DominionCore,
    };
    assert_ne!(combat, hash_tick(snapshot.clone(), &changed));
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
        let changed_hashes = hash_pair(initial_state_for(&state(75)), snapshot.clone(), &changed);
        assert_ne!(hashes, changed_hashes);
    }
}

#[test]
fn hash_reads_every_field_of_the_state_and_events() {
    let baseline_state = state(75);
    let baseline_events = damage_events();
    let baseline = hash_tick(baseline_state.clone(), &baseline_events);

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
            hash_tick(changed, &baseline_events).result_hash
        );
    }

    let mut changed_events = baseline_events.clone();
    changed_events.events[0].payload = EventPayload::Damage {
        amount: 24,
        skill_slot: Some(0),
    };
    assert_ne!(
        baseline.result_hash,
        hash_tick(baseline_state.clone(), &changed_events).result_hash
    );
}

/// The durable context is metadata beside the timeline, not a hash input.
#[test]
fn hash_does_not_read_the_durable_context() {
    let write = |timing: &DurableContext| {
        let temp = tempfile::tempdir().unwrap();
        let mut writer = McfrWriter::create_with(
            temp.path().join("timing.mcfr"),
            Producer::Game,
            ref_catalog(),
            timing,
            &layout(),
        )
        .unwrap();
        let snapshot = state(75);
        writer
            .append_tick(initial_state_for(&snapshot), &empty_events())
            .unwrap();
        writer
            .append_tick(snapshot.clone(), &damage_events())
            .unwrap();
        writer
            .finish(&test_settlement(), &identities(&snapshot))
            .unwrap()
    };
    let baseline = write(&context());
    let mut changed_context = context();
    changed_context.logic_step = Rational {
        numerator: 1,
        denominator: 20,
    };
    let changed = write(&changed_context);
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
    let baseline = hash_tick(state(75), &ordered);
    ordered.events.reverse();
    let reversed = hash_tick(state(75), &ordered);
    assert_ne!(baseline.result_hash, reversed.result_hash);
}

#[test]
fn embedded_layout_is_not_a_hash_input() {
    let mut other = layout();
    other.blue_mut().unwrap().units[0].position.x = 20;
    let directory = tempfile::tempdir().unwrap();
    let events = damage_events();
    let left = write_fight(&directory.path().join("left.mcfr"), state(75), &events);
    let path = directory.path().join("right.mcfr");
    let mut writer =
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &other).unwrap();
    let tick1 = state(75);
    writer
        .append_tick(initial_state_for(&tick1), &empty_events())
        .unwrap();
    writer.append_tick(tick1, &events).unwrap();
    let right = writer
        .finish(&test_settlement(), &identities(&state(75)))
        .unwrap();
    assert_eq!(left, right);
    assert_eq!(
        McfrReader::open_with(path, ref_catalog()).unwrap().layout(),
        &other
    );
}

#[test]
fn embedded_layout_rejects_invalid_placements() {
    let mut bad = layout();
    bad.blue_mut().unwrap().units[0].position.x = -999;
    bad.blue_mut().unwrap().units[0].position.y = 20;
    let temp = tempfile::tempdir().unwrap();
    assert!(
        McfrWriter::create_with(
            temp.path().join("bad.mcfr"),
            Producer::Game,
            ref_catalog(),
            &context(),
            &bad
        )
        .is_err()
    );
}

#[test]
fn writer_refuses_a_live_formation_that_disagrees_with_its_identity() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-formations.mcfr");
    let mut writer =
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    let mut invalid = state(75);
    let initial = initial_state_for(&invalid);
    invalid.live_units[0].formation_id = Some(2);
    writer.append_tick(initial, &empty_events()).unwrap();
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
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    let mut ordered = state(75);
    ordered.rebirths.push(RebirthState {
        unit_id: 4,
        ..ordered.rebirths[0]
    });
    let mut reversed = ordered.clone();
    reversed.rebirths.reverse();
    let initial = initial_state_for(&ordered);
    writer
        .append_tick(initial.clone(), &empty_events())
        .unwrap();
    writer
        .append_tick(reversed.clone(), &damage_events())
        .unwrap();
    assert_eq!(
        writer
            .finish(&test_settlement(), &identities(&ordered))
            .unwrap(),
        hash_tick(ordered.clone(), &damage_events())
    );
    assert_eq!(
        McfrReader::open_with(path, ref_catalog())
            .unwrap()
            .state(1)
            .unwrap(),
        ordered
    );

    for borrowed in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut writer = McfrWriter::create_with(
            temp.path().join("validation.mcfr"),
            Producer::Game,
            ref_catalog(),
            &context(),
            &layout(),
        )
        .unwrap();
        writer
            .append_canonical_tick_ref(&initial, &empty_events())
            .unwrap();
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
        let temp = tempfile::tempdir().unwrap();
        let mut writer = McfrWriter::create_with(
            temp.path().join("validation.mcfr"),
            Producer::Game,
            ref_catalog(),
            &context(),
            &layout(),
        )
        .unwrap();
        writer
            .append_tick(initial_state_for(&state(100)), &empty_events())
            .unwrap();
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
fn invalid_events_permanently_stop_the_writer() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-events.mcfr");
    let mut invalid = damage_events();
    invalid.events[0].target = None;
    let mut file =
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    let writer = &mut file;
    writer
        .append_tick(initial_state_for(&state(100)), &empty_events())
        .unwrap();
    writer.append_tick(state(100), &damage_events()).unwrap();
    let error = writer
        .append_canonical_tick_ref(&state(75), &invalid)
        .unwrap_err();
    assert!(error.to_string().contains("damage event requires target"));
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
    assert!(
        file.finish(&test_settlement(), &identities(&state(75)))
            .is_err()
    );
    assert!(!path.exists());
}

#[test]
fn writer_rejects_partial_projectile_channel() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-event.mcfr");
    let mut writer =
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    writer
        .append_tick(initial_state_for(&state(100)), &empty_events())
        .unwrap();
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
    layout.blue_mut().unwrap().contraptions[1].type_name = "missile".into();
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
        let temp = tempfile::tempdir().unwrap();
        let mut writer = McfrWriter::create_with(
            temp.path().join("fight.mcfr"),
            Producer::Game,
            ref_catalog(),
            &context(),
            &layout,
        )
        .unwrap();
        writer
            .append_tick(initial_state_for(&state), &empty_events())
            .unwrap();
        writer.append_tick(state, batch).unwrap();
        writer.finish(&settlement, &manifest)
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
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout).unwrap();
    writer
        .append_tick(initial_state_for(&snapshot), &empty_events())
        .unwrap();
    // The live-game recorder may first observe a projectile in the snapshot, without a release hook.
    let mut first = snapshot.clone();
    first.projectiles[0].projectile_id = 1;
    snapshot.projectiles.insert(0, first.projectiles[0].clone());
    writer
        .append_tick(first, &TransitionEvents { events: vec![] })
        .unwrap();
    writer.append_tick(snapshot, &events).unwrap();
    let hashes = writer.finish(&test_settlement(), &ids).unwrap();
    assert_eq!(
        McfrReader::open_with(&path, ref_catalog())
            .unwrap()
            .identities(),
        &ids
    );

    let missing = directory.path().join("missing-missile.mcfr");
    rewrite_archive(&path, &missing, |entries| {
        let identities_entry = entries
            .iter_mut()
            .find(|(name, _)| name == "identities.json")
            .unwrap();
        let mut manifest: serde_json::Value = serde_json::from_slice(&identities_entry.1).unwrap();
        manifest["missiles"] = json!([]);
        manifest.sort_all_objects();
        identities_entry.1 = serde_json::to_vec(&manifest).unwrap();
    });
    assert_eq!(McfrReader::published(&missing).unwrap().hashes, hashes);
    assert!(
        McfrReader::open_with(&missing, ref_catalog())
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
    let read = McfrReader::open_with(&path, ref_catalog())
        .unwrap()
        .state(1)
        .unwrap();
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
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    let tick1 = state(75);
    let mut manifest = identities(&tick1);
    manifest.shields.push(ShieldIdentity {
        initial_max_energy: None,
        shield_id: 2,
        team_id: 1,
        source: ShieldOrigin::SpawnedTemporary { owner },
    });
    writer
        .append_tick(initial_state_for(&tick1), &empty_events())
        .unwrap();
    writer.append_tick(tick1, &events).unwrap();
    writer.finish(&test_settlement(), &manifest).unwrap();
    assert_eq!(
        McfrReader::open_with(&path, ref_catalog())
            .unwrap()
            .events(1)
            .unwrap(),
        events
    );
}

#[test]
fn writer_rejects_projectile_as_terrain_created_source() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-terrain-source.mcfr");
    let mut writer =
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    writer
        .append_tick(initial_state_for(&state(75)), &empty_events())
        .unwrap();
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
    let reader = McfrReader::open_with(&path, ref_catalog()).unwrap();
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
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    let mut snapshot = state(75);
    let manifest = identities(&snapshot);
    let mut initial = initial_state_for(&snapshot);
    initial.terrains.clear();
    snapshot.terrains.clear();
    writer.append_tick(initial, &empty_events()).unwrap();
    writer.append_tick(snapshot, &events).unwrap();
    writer.finish(&test_settlement(), &manifest).unwrap();
    assert_eq!(
        McfrReader::open_with(&path, ref_catalog())
            .unwrap()
            .events(1)
            .unwrap(),
        events
    );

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
#[allow(clippy::too_many_lines)]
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
    let mut initial = initial_state_for(&snapshot);
    initial.terrains.clear();
    let mut writer =
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    writer
        .append_tick(initial.clone(), &empty_events())
        .unwrap();
    writer.append_tick(snapshot.clone(), &events).unwrap();
    writer.finish(&test_settlement(), &manifest).unwrap();
    let reader = McfrReader::open_with(&path, ref_catalog()).unwrap();
    assert_eq!(reader.events(1).unwrap(), events);
    assert_eq!(reader.identities().terrains, manifest.terrains);

    // A terrain removed on a tick must not remain present in that tick's snapshot.
    let mut bad_snapshot = snapshot;
    bad_snapshot
        .terrains
        .insert(0, fire_state(1, QVec3 { x: 8, y: 0, z: 12 }, None));
    let temp = tempfile::tempdir().unwrap();
    let mut bad_writer = McfrWriter::create_with(
        temp.path().join("fight.mcfr"),
        Producer::Game,
        ref_catalog(),
        &context(),
        &layout(),
    )
    .unwrap();
    bad_writer.append_tick(initial, &empty_events()).unwrap();
    bad_writer.append_tick(bad_snapshot, &events).unwrap();
    assert!(bad_writer.finish(&test_settlement(), &manifest).is_err());
}

#[test]
fn writer_rejects_inconsistent_shield_active_order() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("invalid-shield.mcfr");
    let mut invalid = state(100);
    let initial = initial_state_for(&invalid);
    invalid.shields[0].active_order = None;
    let mut writer =
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    writer.append_tick(initial, &empty_events()).unwrap();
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
    let initial = initial_state_for(&invalid);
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
        McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    writer.append_tick(initial, &empty_events()).unwrap();
    assert!(
        writer
            .append_tick(invalid, &TransitionEvents { events: Vec::new() })
            .is_err()
    );
    assert!(!path.exists());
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

fn empty_events() -> TransitionEvents {
    TransitionEvents { events: Vec::new() }
}

/// Derives a valid `S(0)` snapshot corresponding to a test `S(1)` snapshot:
/// empty projectiles and rebirths, with every deployed unit (including units
/// that are in `rebirths` at `S(1)`) alive in strict `(team_id, z, x)` order.
fn initial_state_for(snapshot: &WorldSnapshot) -> WorldSnapshot {
    let mut initial = snapshot.clone();
    initial.projectiles.clear();
    for task in initial.rebirths.drain(..) {
        let mut live = unit(
            task.unit_id,
            task.team_id,
            i64::try_from(task.unit_id).unwrap() * 100 - 100,
            100,
            false,
        );
        live.formation_id = Some(u64::from(task.team_id) + 1);
        initial.live_units.push(live);
    }
    initial.canonicalize();
    initial
}

fn write_fight(
    path: &std::path::Path,
    snapshot: WorldSnapshot,
    events: &TransitionEvents,
) -> Hashes {
    let mut writer =
        McfrWriter::create_with(path, Producer::Game, ref_catalog(), &context(), &layout())
            .unwrap();
    let identities = identities(&snapshot);
    let initial = initial_state_for(&snapshot);
    writer.append_tick(initial, &empty_events()).unwrap();
    writer.append_tick(snapshot, events).unwrap();
    writer.finish(&test_settlement(), &identities).unwrap()
}

fn hash_tick(state: WorldSnapshot, events: &TransitionEvents) -> Hashes {
    hash_pair(initial_state_for(&state), state, events)
}

fn hash_pair(
    mut initial: WorldSnapshot,
    mut state: WorldSnapshot,
    events: &TransitionEvents,
) -> Hashes {
    initial.canonicalize();
    state.canonicalize();
    let mut hasher = mechcore_frame::hash::TrajectoryHasher::default();
    hasher.append(0, &initial, &empty_events()).unwrap();
    hasher.append(1, &state, events).unwrap();
    hasher.finish(&test_settlement()).unwrap()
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
                    lock_target: Some(ObjectRef::new(
                        ObjectKind::Unit,
                        if id == 1 { 2 } else { 1 },
                    )),
                    attack_target: Some(ObjectRef::new(
                        ObjectKind::Unit,
                        if id == 1 { 2 } else { 1 },
                    )),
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
            McfrWriter::create_with(&path, Producer::Game, ref_catalog(), &context(), &layout())
                .unwrap();
        let tick1 = state(75);
        writer
            .append_tick(initial_state_for(&tick1), &empty_events())
            .unwrap();
        writer.append_tick(tick1, &damage_events()).unwrap();
        let mut settlement = test_settlement();
        settlement.teams[0].score = score;
        settlement.teams[0].retained_contraptions = retained;
        writer.finish(&settlement, &identities(&state(75))).unwrap();
        readers.push(McfrReader::open_with(path, ref_catalog()).unwrap());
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
    let initial = initial_state_for(&state(75));
    let mut numbering = mechcore_mcfr::UnitNumbering::of_initial_snapshot(&initial);
    numbering.number_new_units(&snapshot, &events);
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
    assert_eq!(
        McfrReader::open_with(&path, ref_catalog())
            .unwrap()
            .state(1)
            .unwrap(),
        snapshot
    );
    let original = hash_tick(snapshot.clone(), &TransitionEvents { events: Vec::new() });
    snapshot.live_units[0].production_lines[0].interval_time_counter += 1;
    assert_ne!(
        original,
        hash_tick(snapshot.clone(), &TransitionEvents { events: Vec::new() })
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

#[test]
fn mcfr_0_31_rejects_legacy_0_30_and_malformed_layout_json() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("v031.mcfr");
    write_fight(&path, state(75), &damage_events());

    // Self-contained open succeeds and preserves explicit resolved physical `map`.
    let self_reader = McfrReader::open_self_contained(&path).unwrap();
    assert_eq!(
        self_reader.layout().map.as_deref(),
        Some(ref_catalog().default_physical_map())
    );
    assert_eq!(HASH_PROFILE, "30");

    let rewrite = |out_name: &str, target_member: &str, replace: &dyn Fn(&[u8]) -> Vec<u8>| {
        let out = directory.path().join(out_name);
        let mut src = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut dst = zip::ZipWriter::new(std::fs::File::create(&out).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 0..src.len() {
            let mut entry = src.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            if name == target_member {
                bytes = replace(&bytes);
            }
            dst.start_file(name, opts).unwrap();
            dst.write_all(&bytes).unwrap();
        }
        dst.finish().unwrap();
        out
    };

    // Legacy 0.30.0 container version fails closed under both openers.
    let legacy_ver = rewrite("legacy-030.mcfr", "meta.json", &|bytes| {
        let mut meta: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        meta["mcfr_format"] = json!("0.30.0");
        serde_json::to_vec(&meta).unwrap()
    });
    assert!(McfrReader::open_with(&legacy_ver, ref_catalog()).is_err());
    assert!(McfrReader::open_self_contained(&legacy_ver).is_err());

    // layout.json missing `map` fails closed.
    let no_map = rewrite("no-map.mcfr", "layout.json", &|bytes| {
        let mut val: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        val.as_object_mut().unwrap().remove("map");
        val.sort_all_objects();
        serde_json::to_vec(&val).unwrap()
    });
    assert!(McfrReader::open_with(&no_map, ref_catalog()).is_err());
    assert!(McfrReader::open_self_contained(&no_map).is_err());

    // Legacy top-level `blue`/`red` layout.json fails closed.
    let legacy_layout = rewrite("legacy-layout.mcfr", "layout.json", &|_bytes| {
        let mut val = json!({
            "kind": "layout",
            "game_build": game_build(),
            "seed": 42,
            "round": 1,
            "blue": {"units": []},
            "red": {"units": []}
        });
        val.sort_all_objects();
        serde_json::to_vec(&val).unwrap()
    });
    assert!(McfrReader::open_with(&legacy_layout, ref_catalog()).is_err());
    assert!(McfrReader::open_self_contained(&legacy_layout).is_err());
}
