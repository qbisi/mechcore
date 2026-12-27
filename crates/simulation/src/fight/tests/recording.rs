//! Check the first observable change, separately for the running mechanism
//! and for its serialization. These synthetic layouts are software tests.
use super::*;
use mechcore_mcfr::{BuildingDestroyedReason, EventKind};

const SEED: i32 = 4242;

struct Probe {
    fight: MemoryRecording,
    /// Lazily populated prefix of per-tick canonical hashes (`0..=computed`).
    ticks: std::cell::RefCell<Vec<String>>,
}

impl Probe {
    fn new(layout: &[u8]) -> Self {
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let parsed = mechcore_document::parse_yaml(layout).unwrap();
        let fight = crate::simulate(
            catalog,
            &parsed,
            Record::Memory,
            &crate::SimulationOptions::default().with_seed(Some(SEED)),
        )
        .unwrap()
        .recording
        .unwrap();
        Self {
            fight,
            ticks: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn writer(&self) -> McfrWriter {
        let timing = self.fight.meta().durable_context;
        McfrWriter::hash_only(&DurableContext {
            combat_round: timing.combat_round,
            logic_step: timing.logic_step,
            time_units_per_second: timing.time_units_per_second,
            match_seed: SEED,
        })
        .unwrap()
    }

    fn ensure_baseline_ticks(&self, up_to: u32) {
        let needed = usize::try_from(up_to).unwrap() + 1;
        if self.ticks.borrow().len() >= needed {
            return;
        }
        let ticks = self.rehash_to(up_to, |_, _, _| {});
        *self.ticks.borrow_mut() = ticks;
    }

    /// Hold every other field fixed up to `up_to`. This prevents a later
    /// consequence of the mechanism from masking a missing hash field while
    /// avoiding rehashing the tail of long fights after the tested tick.
    fn rehash_to(
        &self,
        up_to: u32,
        mut change: impl FnMut(u32, &mut WorldSnapshot, &mut Vec<Event>),
    ) -> Vec<String> {
        let mut writer = self.writer();
        let mut ticks = Vec::with_capacity(usize::try_from(up_to).unwrap() + 1);
        for tick in 0..=up_to {
            let mut state = self.fight.state(tick).unwrap().into_owned();
            let mut events = self.fight.events(tick).unwrap().into_owned();
            change(tick, &mut state, &mut events.events);
            ticks.push(writer.append_tick(state, &events).unwrap().tick_hash);
        }
        ticks
    }

    fn field(&self, at: u32, change: impl FnMut(u32, &mut WorldSnapshot, &mut Vec<Event>)) {
        self.ensure_baseline_ticks(at);
        let ticks = self.rehash_to(at, change);
        let baseline = self.ticks.borrow();
        let first = ticks.iter().zip(baseline.iter()).position(|(l, r)| l != r);
        assert_eq!(first, Some(usize::try_from(at).unwrap()));
    }

    /// Replay the simulator up to the boundary in question. None of these
    /// layouts creates dynamic units before the tested action.
    fn mechanism(&self, at: u32, mut change: impl FnMut(u32, &mut Simulation)) {
        self.ensure_baseline_ticks(at);
        let baseline = self.ticks.borrow();
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let (_, layout) =
            crate::layout::compile_deployment(self.fight.layout().clone(), catalog, false).unwrap();
        let mut sim = Simulation::new_unprepared_with_catalog(&layout, catalog, SEED).unwrap();
        sim.prepare_and_enter_fight().unwrap();
        let mut writer = self.writer();
        let s0_digest = writer
            .append_tick(sim.snapshot(), &TransitionEvents { events: Vec::new() })
            .unwrap()
            .tick_hash;
        assert_eq!(&s0_digest, &baseline[0], "S(0) must match");
        for tick in 1..=at {
            change(tick, &mut sim);
            let events = sim.step(u64::from(tick - 1)).unwrap();
            sim.close_tick().unwrap();
            let digest = writer
                .append_tick(sim.snapshot(), &events)
                .unwrap()
                .tick_hash;
            let original = &baseline[usize::try_from(tick).unwrap()];
            assert_eq!(
                &digest == original,
                tick < at,
                "unexpected hash at tick {tick}, expected first change at {at}"
            );
        }
    }

    fn first(&self, kind: EventKind) -> (u32, Event) {
        (1..=self.fight.terminal_tick())
            .find_map(|tick| {
                self.fight
                    .events(tick)
                    .unwrap()
                    .events
                    .iter()
                    .find(|e| e.kind() == kind)
                    .cloned()
                    .map(|e| (tick, e))
            })
            .expect("missing event")
    }
}

#[test]
fn turning_is_visible_at_the_transfer() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let probe = Probe::new(
        br"kind: layout
round: 1
blue:
  units:
  - {name: hacker, index: 0, position: {x: -5, y: -105}}
red:
  units:
  - {name: crawler, index: 0, position: {x: 5, y: -100}}
",
    );
    let (at, event) = probe.first(EventKind::UnitTeamChanged);
    let id = event.subject.unwrap().id;
    assert_eq!(
        (event.source, event.source_team_id, event.target),
        (None, None, None)
    );
    assert_eq!(
        event.payload,
        EventPayload::UnitTeamChanged {
            previous_team_id: 1,
            new_team_id: 0
        }
    );
    let membership = |tick| {
        let snapshot = probe.fight.state(tick).unwrap();
        let unit = snapshot
            .live_units
            .iter()
            .find(|u| u.unit_id == id)
            .unwrap();
        (unit.team_id, unit.formation_id)
    };
    assert_eq!(membership(at - 1), (1, Some(2)));
    assert_eq!(membership(at), (0, None));
    probe.mechanism(at, |tick, sim| {
        if tick == at {
            sim.translations.retain(|entry| entry.target != id);
        }
    });
    probe.mechanism(at, |tick, sim| {
        if tick == at {
            let entry = sim
                .translations
                .iter_mut()
                .find(|entry| entry.target == id)
                .unwrap();
            entry.progress = i32::try_from(sim.actors[&id].life - 1).unwrap();
        }
    });
    probe.field(at, |_, _, events| {
        events.retain(|e| e.kind() != EventKind::UnitTeamChanged);
    });
    assert_eq!(at, 103);
}

#[test]
fn a_laser_kill_is_followed_by_teardown_without_a_combat_attacker() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let probe = Probe::new(
        br"kind: layout
round: 1
blue:
  units:
  - {name: melting_point, index: 0, position: {x: 0, y: -60}}
red:
  units:
  - {name: rhino, index: 0, position: {x: 5, y: -105}}
",
    );
    let (at, _) = probe.first(EventKind::UnitDied);
    let (end, tower) = probe.first(EventKind::BuildingDestroyed);
    assert_eq!(end, at + 1);
    assert!(matches!(
        tower.payload,
        EventPayload::BuildingDestroyed {
            reason: BuildingDestroyedReason::TeamDefeated,
            ..
        }
    ));
    assert_eq!((tower.source, tower.source_team_id), (None, None));
    probe.mechanism(end, |tick, sim| {
        if tick == end {
            assert!(sim.ending.late_building_events_pending);
            sim.ending.late_building_events_pending = false;
        }
    });
    probe.field(end, |_, _, events| {
        events.retain(|e| e.kind() != EventKind::BuildingDestroyed);
    });
    // A combat fall requires an attacker. Unlike a unit's death reason
    // this tag cannot be swapped in isolation in a valid tick.
    let mut events = probe.fight.events(end).unwrap().into_owned();
    for event in &mut events.events {
        if let EventPayload::BuildingDestroyed { reason, .. } = &mut event.payload {
            *reason = BuildingDestroyedReason::Combat;
        }
    }
    assert!(
        probe
            .writer()
            .append_tick(probe.fight.state(end).unwrap().into_owned(), &events)
            .is_err()
    );
    assert_eq!(end, 118);
}
