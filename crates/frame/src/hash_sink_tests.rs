use super::*;
use crate::{
    DurableContext, HASH_PROFILE, Producer, Rational, TeamSettlement, TransitionEvents,
    WorldSnapshot,
};

fn started() -> HashSink {
    let mut sink = HashSink::new();
    sink.on_start(&FrameHeader {
        producer: Producer::Simulator,
        game_build: "test".into(),
        pack_fingerprint: None,
        context: DurableContext {
            logic_step: Rational {
                numerator: 1,
                denominator: 20,
            },
            time_units_per_second: 2000,
            combat_round: 1,
            match_seed: 1,
        },
    })
    .unwrap();
    sink
}

fn frame(tick: u32) -> TickFrame {
    TickFrame {
        tick,
        state: WorldSnapshot::default(),
        events: TransitionEvents { events: vec![] },
    }
}

fn settlement() -> Settlement {
    Settlement {
        formations: vec![],
        teams: (0..2)
            .map(|team_id| TeamSettlement {
                team_id,
                score: 0,
                retained_contraptions: vec![],
            })
            .collect(),
    }
}

#[test]
fn streaming_matches_individual_tick_and_result_verification() {
    assert_eq!(HASH_PROFILE, "30");
    let mut sink = started();
    let mut hashes = Vec::new();
    for tick in 0..=2 {
        let frame = frame(tick);
        let digest = hash::tick_hash(tick, &frame.state, &frame.events).unwrap();
        hashes.push(digest);
        assert_eq!(sink.on_tick(&frame).unwrap(), ControlFlow::Continue(()));
        assert_eq!(sink.tick_count(), tick);
        assert_eq!(sink.last_tick_hash(), Some(digest));
        assert_eq!(sink.last_tick_hash_hex(), Some(hash::hex(&digest)));
    }
    let result = sink
        .on_finish(&Identities::default(), &settlement())
        .unwrap();
    assert_eq!(result, hash::result_hash(&hashes, &settlement()).unwrap());
    result.validate_encoding().unwrap();
}

#[test]
fn skipped_tick_poisons_the_sink_and_prevents_finalization() {
    let mut sink = started();
    assert!(sink.on_tick(&frame(1)).is_err());
    assert!(sink.on_tick(&frame(0)).is_err());
    assert!(
        sink.on_finish(&Identities::default(), &settlement())
            .is_err()
    );
}

#[test]
fn entry_snapshot_alone_cannot_settle_a_trajectory() {
    let mut sink = started();
    assert_eq!(sink.on_tick(&frame(0)).unwrap(), ControlFlow::Continue(()));
    assert!(
        sink.on_finish(&Identities::default(), &settlement())
            .is_err()
    );
}
