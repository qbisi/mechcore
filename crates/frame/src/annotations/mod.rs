//! Authoritative single-tick simulation execution annotations.
//!
//! [`TickAnnotations`] carries high-level runtime facts already decided by
//! `mechcore-simulation` on the current logical tick that sit outside the
//! canonical world-recording hash ([`crate::TickFrame`]). Consumers such as
//! `mechcore-engine::timeline` project [`AnnotatedTick`] directly without
//! reverse-engineering declarative state machines or rule specs, while
//! world-recording codecs (`mechcore-mcfr`) ignore this layer completely.
//!
//! # Invariants
//!
//! - Every annotation records an immediate fact decided on the current tick
//!   (never cross-tick spans or trajectory history).
//! - Enabling or disabling annotation collection must be 100% transparent to
//!   RNG consumption, entity numbering, [`crate::TickFrame`], and
//!   [`crate::Settlement`].

use std::ops::ControlFlow;

use serde::{Deserialize, Serialize};

use crate::{
    AbortReason, FrameHeader, FrameSink, Identities, IdentityDelta, Result, Settlement, TickFrame,
};

/// Whether a runtime skill slot belongs to a unit's primary or extra slot set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSlotRoleTag {
    Main,
    Extra,
}

/// Authoritative runtime slot-to-weapon binding for one flat unit skill slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSlotBinding {
    pub slot: u16,
    pub slot_id: String,
    pub subslot_index: u16,
    pub role: SkillSlotRoleTag,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub emp_immune: bool,
    pub weapon_indices: Vec<i32>,
}

/// Runtime skill slot layout emitted for a unit on spawn or deferred slot install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitSkillBinding {
    pub unit_id: u64,
    pub slots: Vec<SkillSlotBinding>,
}

/// Direction of a declarative movement (`locomotion`) transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocomotionKind {
    Enter,
    Exit,
}

/// Reason a declarative movement (`locomotion`) transition ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocomotionEndReason {
    Completed,
    Interrupted,
}

/// Immediate movement-transition lifecycle fact decided on the current tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum LocomotionAnnotation {
    /// A timed movement transition started on this tick with post-callback
    /// evaluated target duration `duration_ticks`.
    Started {
        unit_id: u64,
        kind: LocomotionKind,
        duration_ticks: u32,
    },
    /// An already-active timed movement transition had its target duration
    /// rescaled on this tick.
    DurationUpdated { unit_id: u64, duration_ticks: u32 },
    /// An active timed movement transition completed or was interrupted on this tick.
    Ended {
        unit_id: u64,
        reason: LocomotionEndReason,
    },
}

/// Immediate state entry of a stateful declarative behavior FSM (`states.len() > 1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BehaviorStateAnnotation {
    pub unit_id: u64,
    pub machine: String,
    pub state: String,
    /// Optional timer duration (in logic ticks) scheduled when entering `state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer_ticks: Option<u32>,
}

/// Authoritative geometry of a sweep attack prepared on the current tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepAnnotation {
    pub unit_id: u64,
    pub slot: u16,
    /// Sweep strip start point `[x, z]` in world centimetres.
    pub start: [i64; 2],
    /// Sweep strip end point `[x, z]` in world centimetres.
    pub end: [i64; 2],
    /// Strip width in world centimetres.
    pub width: i64,
    /// Nominal visual sweep duration in logic ticks.
    pub duration_ticks: u32,
    pub targets_air: bool,
    pub crosses_shields: bool,
}

/// Authoritative on-death detonation executed on the current tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeathDetonationAnnotation {
    pub unit_id: u64,
    /// Total detonation splash radius in world centimetres (including collision radius).
    pub radius_cm: i64,
}

/// Authoritative permanent preemption activation executed on the current tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreemptionAnnotation {
    pub unit_id: u64,
    pub slot: u16,
    /// Nominal transition duration in logic ticks (`0` for instant takeover).
    pub duration_ticks: u32,
}

/// Collection of authoritative simulation annotations emitted for one logical tick.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TickAnnotations {
    /// Final combat frame, including a forced time limit. Early observer stops do not count.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
    /// Sentry missile launches, including projectiles removed on their launch tick.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missile_launches: Vec<crate::MissileIdentity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit_skills: Vec<UnitSkillBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locomotion: Vec<LocomotionAnnotation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behavior_states: Vec<BehaviorStateAnnotation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sweeps: Vec<SweepAnnotation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub death_detonations: Vec<DeathDetonationAnnotation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preemptions: Vec<PreemptionAnnotation>,
}

impl TickAnnotations {
    /// Returns `true` when no annotations were recorded on this tick.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.terminal
            && self.missile_launches.is_empty()
            && self.unit_skills.is_empty()
            && self.locomotion.is_empty()
            && self.behavior_states.is_empty()
            && self.sweeps.is_empty()
            && self.death_detonations.is_empty()
            && self.preemptions.is_empty()
    }

    /// Clears all annotation vectors while retaining allocated capacity.
    pub fn clear(&mut self) {
        self.terminal = false;
        self.missile_launches.clear();
        self.unit_skills.clear();
        self.locomotion.clear();
        self.behavior_states.clear();
        self.sweeps.clear();
        self.death_detonations.clear();
        self.preemptions.clear();
    }
}

/// Borrowed composition of one canonical [`TickFrame`] and its corresponding
/// [`TickAnnotations`].
#[derive(Clone, Copy, Debug)]
pub struct AnnotatedTick<'a> {
    pub frame: &'a TickFrame,
    pub annotations: &'a TickAnnotations,
}

/// Single-consumption streaming consumer receiving both canonical [`TickFrame`]s
/// and authoritative [`TickAnnotations`] directly from `mechcore-simulation`.
///
/// Shares the exact lifecycle, poisoning, and early-stop contract of [`FrameSink`].
pub trait AnnotatedFrameSink: Sized {
    type Output;

    /// Called once before any tick or identity delta with immutable stream metadata.
    ///
    /// # Errors
    ///
    /// Returns an error if called more than once, if `header` fails validation,
    /// or if sink initialization fails.
    fn on_start(&mut self, header: &FrameHeader) -> Result<()>;

    /// Optional incremental identity hook called at `tick >= 0`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::Invalid`] if called before `on_start`, if `tick`
    /// moves backwards, or if an entity is redeclared with conflicting attributes.
    fn on_identity_delta(&mut self, _tick: u32, _delta: &IdentityDelta) -> Result<()> {
        Ok(())
    }

    /// Consumes one strictly sequential logical tick (`0..=N`) paired with its
    /// authoritative [`TickAnnotations`].
    ///
    /// # Errors
    ///
    /// Returns an error on lifecycle violation, non-sequential `tick`,
    /// non-canonical snapshot, invalid object keys/references, or sink failure.
    fn on_tick(&mut self, tick: AnnotatedTick<'_>) -> Result<ControlFlow<()>>;

    /// Completes the stream after natural settlement (`N >= 1`).
    ///
    /// # Errors
    ///
    /// Returns an error on zero-tick completion, poisoned state, invalid
    /// settlement or identities, or commit failure.
    fn on_finish(self, identities: &Identities, settlement: &Settlement) -> Result<Self::Output>;

    /// Aborts the stream before [`Self::on_finish`].
    fn on_abort(self, _reason: AbortReason) {}
}

/// Adapter lifting any canonical [`FrameSink`] into an [`AnnotatedFrameSink`]
/// by ignoring [`TickAnnotations`].
pub struct IgnoreAnnotations<S>(pub S);

impl<S: FrameSink> AnnotatedFrameSink for IgnoreAnnotations<S> {
    type Output = S::Output;

    fn on_start(&mut self, header: &FrameHeader) -> Result<()> {
        self.0.on_start(header)
    }

    fn on_identity_delta(&mut self, tick: u32, delta: &IdentityDelta) -> Result<()> {
        self.0.on_identity_delta(tick, delta)
    }

    fn on_tick(&mut self, tick: AnnotatedTick<'_>) -> Result<ControlFlow<()>> {
        self.0.on_tick(tick.frame)
    }

    fn on_finish(self, identities: &Identities, settlement: &Settlement) -> Result<Self::Output> {
        self.0.on_finish(identities, settlement)
    }

    fn on_abort(self, reason: AbortReason) {
        self.0.on_abort(reason);
    }
}

/// Fan-out [`AnnotatedFrameSink`] driving two downstream annotated sinks from
/// a single annotated frame stream.
pub struct AnnotatedTeeSink<A, B> {
    first: A,
    second: B,
    state: crate::SinkState,
}

impl<A, B> AnnotatedTeeSink<A, B> {
    #[must_use]
    pub const fn new(first: A, second: B) -> Self {
        Self {
            first,
            second,
            state: crate::SinkState::Ready,
        }
    }
}

impl<A: AnnotatedFrameSink, B: AnnotatedFrameSink> AnnotatedFrameSink for AnnotatedTeeSink<A, B> {
    type Output = (A::Output, B::Output);

    fn on_start(&mut self, header: &FrameHeader) -> Result<()> {
        if self.state != crate::SinkState::Ready {
            self.state = crate::SinkState::Poisoned;
            return Err(crate::Error::invalid(
                "AnnotatedFrameSink::on_start called on a started or poisoned AnnotatedTeeSink",
            ));
        }
        self.state = crate::SinkState::Poisoned;
        self.first.on_start(header)?;
        self.second.on_start(header)?;
        self.state = crate::SinkState::Streaming;
        Ok(())
    }

    fn on_identity_delta(&mut self, tick: u32, delta: &IdentityDelta) -> Result<()> {
        if self.state != crate::SinkState::Streaming {
            self.state = crate::SinkState::Poisoned;
            return Err(crate::Error::invalid(
                "AnnotatedTeeSink is not in streaming state",
            ));
        }
        self.state = crate::SinkState::Poisoned;
        self.first.on_identity_delta(tick, delta)?;
        self.second.on_identity_delta(tick, delta)?;
        self.state = crate::SinkState::Streaming;
        Ok(())
    }

    fn on_tick(&mut self, tick: AnnotatedTick<'_>) -> Result<ControlFlow<()>> {
        if self.state != crate::SinkState::Streaming {
            self.state = crate::SinkState::Poisoned;
            return Err(crate::Error::invalid(
                "AnnotatedTeeSink is not in streaming state",
            ));
        }
        self.state = crate::SinkState::Poisoned;
        if self.first.on_tick(tick)?.is_break() {
            self.state = crate::SinkState::Stopped;
            return Ok(ControlFlow::Break(()));
        }
        let flow = self.second.on_tick(tick)?;
        self.state = if flow.is_break() {
            crate::SinkState::Stopped
        } else {
            crate::SinkState::Streaming
        };
        Ok(flow)
    }

    fn on_finish(self, identities: &Identities, settlement: &Settlement) -> Result<Self::Output> {
        if self.state != crate::SinkState::Streaming {
            self.first.on_abort(AbortReason::ProducerFailed(
                "AnnotatedTeeSink::on_finish called on unstarted or poisoned sink".into(),
            ));
            self.second.on_abort(AbortReason::ProducerFailed(
                "AnnotatedTeeSink::on_finish called on unstarted or poisoned sink".into(),
            ));
            return Err(crate::Error::invalid(
                "AnnotatedTeeSink::on_finish requires a streaming, unpoisoned sink",
            ));
        }
        let first_out = match self.first.on_finish(identities, settlement) {
            Ok(out) => out,
            Err(err) => {
                self.second
                    .on_abort(AbortReason::ProducerFailed(err.to_string()));
                return Err(err);
            }
        };
        let second_out = self.second.on_finish(identities, settlement)?;
        Ok((first_out, second_out))
    }

    fn on_abort(self, reason: AbortReason) {
        self.first.on_abort(reason.clone());
        self.second.on_abort(reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DurableContext, Event, EventPayload, LiveUnitState, MotionState, ObjectKind, ObjectRef,
        PersonalShieldState, Producer, QPlanar, QVec3, Rational, Settlement, TeamSettlement,
        TransitionEvents, UnitNumbering, Visibility, WorldSnapshot,
    };

    fn minimal_unit(unit_id: u64, team_id: u32, x: i64, z: i64) -> LiveUnitState {
        LiveUnitState {
            unit_id,
            unit_type_id: 1,
            team_id,
            original_team_id: team_id,
            formation_id: None,
            collision_radius: 0,
            position: QVec3 { x, y: 0, z },
            velocity: QPlanar { x: 0, z: 0 },
            body_rotation: 0,
            turret_rotation: None,
            life: crate::GaugeI32 {
                current: 100,
                maximum: 100,
            },
            personal_shield: PersonalShieldState {
                energy: crate::GaugeI32 {
                    current: 0,
                    maximum: 0,
                },
                active: false,
                enabled: false,
            },
            motion_state: MotionState::Idle,
            move_speed: 0,
            domain: crate::Domain::Ground,
            visibility: Visibility::Normal,
            active: true,
            targetable: true,
            rebirth_count: 0,
            mech_lock_target: None,
            skills: Vec::new(),
            buffs: Vec::new(),
            production_lines: Vec::new(),
            siege_elapsed: None,
            control: None,
        }
    }

    fn sample_annotations() -> TickAnnotations {
        TickAnnotations {
            terminal: true,
            missile_launches: vec![crate::MissileIdentity {
                projectile_id: 3,
                team_id: 0,
                contraption_index: 1,
            }],
            unit_skills: vec![UnitSkillBinding {
                unit_id: 10,
                slots: Vec::new(),
            }],
            locomotion: vec![
                LocomotionAnnotation::Started {
                    unit_id: 10,
                    kind: LocomotionKind::Enter,
                    duration_ticks: 20,
                },
                LocomotionAnnotation::DurationUpdated {
                    unit_id: 11,
                    duration_ticks: 10,
                },
                LocomotionAnnotation::Ended {
                    unit_id: 10,
                    reason: LocomotionEndReason::Completed,
                },
            ],
            behavior_states: vec![BehaviorStateAnnotation {
                unit_id: 11,
                machine: "stance".to_owned(),
                state: "active".to_owned(),
                timer_ticks: Some(5),
            }],
            sweeps: vec![SweepAnnotation {
                unit_id: 10,
                slot: 0,
                start: [0, 0],
                end: [100, 0],
                width: 50,
                duration_ticks: 6,
                targets_air: false,
                crosses_shields: false,
            }],
            death_detonations: vec![DeathDetonationAnnotation {
                unit_id: 11,
                radius_cm: 1200,
            }],
            preemptions: vec![PreemptionAnnotation {
                unit_id: 10,
                slot: 1,
                duration_ticks: 30,
            }],
        }
    }

    #[test]
    fn unit_numbering_apply_annotations_remaps_all_six_annotation_kinds() {
        // S(0) empty; tick 1 creates internal IDs 10 (z=20) and 11 (z=10), so
        // canonical creation ordering swaps them: 11 -> 10, 10 -> 11.
        let mut numbering = UnitNumbering::of_initial_snapshot(&WorldSnapshot::default());
        let mut snap = WorldSnapshot {
            live_units: vec![minimal_unit(10, 0, 0, 20), minimal_unit(11, 0, 0, 10)],
            ..WorldSnapshot::default()
        };
        snap.canonicalize();
        let events = vec![
            Event {
                subject: Some(ObjectRef::new(ObjectKind::Unit, 10)),
                source: None,
                target: None,
                source_team_id: Some(0),
                payload: EventPayload::UnitCreated {
                    unit_type_id: 1,
                    team_id: 0,
                    position: QVec3 { x: 0, y: 0, z: 20 },
                },
            },
            Event {
                subject: Some(ObjectRef::new(ObjectKind::Unit, 11)),
                source: None,
                target: None,
                source_team_id: Some(0),
                payload: EventPayload::UnitCreated {
                    unit_type_id: 1,
                    team_id: 0,
                    position: QVec3 { x: 0, y: 0, z: 10 },
                },
            },
        ];
        numbering.number_new_units(&snap, &events);
        assert_eq!(numbering.unit(10), 11);
        assert_eq!(numbering.unit(11), 10);

        let mut ann = sample_annotations();
        assert!(!ann.is_empty());
        numbering.apply_annotations(&mut ann);

        assert_eq!(ann.unit_skills[0].unit_id, 11);
        assert_eq!(
            ann.locomotion,
            vec![
                LocomotionAnnotation::Started {
                    unit_id: 11,
                    kind: LocomotionKind::Enter,
                    duration_ticks: 20,
                },
                LocomotionAnnotation::DurationUpdated {
                    unit_id: 10,
                    duration_ticks: 10,
                },
                LocomotionAnnotation::Ended {
                    unit_id: 11,
                    reason: LocomotionEndReason::Completed,
                },
            ]
        );
        assert_eq!(ann.behavior_states[0].unit_id, 10);
        assert_eq!(ann.sweeps[0].unit_id, 11);
        assert_eq!(ann.death_detonations[0].unit_id, 10);
        assert_eq!(ann.preemptions[0].unit_id, 11);

        ann.clear();
        assert!(ann.is_empty());
    }

    struct CountingAnnotatedSink {
        stop_at: Option<u32>,
        ticks: Vec<u32>,
    }

    impl AnnotatedFrameSink for CountingAnnotatedSink {
        type Output = Vec<u32>;

        fn on_start(&mut self, _header: &FrameHeader) -> Result<()> {
            Ok(())
        }

        fn on_tick(&mut self, tick: AnnotatedTick<'_>) -> Result<ControlFlow<()>> {
            self.ticks.push(tick.frame.tick);
            if self.stop_at == Some(tick.frame.tick) {
                Ok(ControlFlow::Break(()))
            } else {
                Ok(ControlFlow::Continue(()))
            }
        }

        fn on_finish(self, _ids: &Identities, _settlement: &Settlement) -> Result<Vec<u32>> {
            Ok(self.ticks)
        }
    }

    fn dummy_header() -> FrameHeader {
        FrameHeader {
            producer: Producer::Simulator,
            game_build: "1.0.0".to_owned(),
            pack_fingerprint: None,
            context: DurableContext {
                logic_step: Rational {
                    numerator: 1,
                    denominator: 20,
                },
                time_units_per_second: 2_000,
                combat_round: 1,
                match_seed: 1,
            },
        }
    }

    #[test]
    fn annotated_tee_sink_fans_out_and_enforces_lifecycle() {
        let mut tee = AnnotatedTeeSink::new(
            CountingAnnotatedSink {
                stop_at: None,
                ticks: Vec::new(),
            },
            CountingAnnotatedSink {
                stop_at: Some(1),
                ticks: Vec::new(),
            },
        );
        tee.on_start(&dummy_header()).unwrap();
        let f0 = TickFrame {
            tick: 0,
            state: WorldSnapshot::default(),
            events: TransitionEvents { events: Vec::new() },
        };
        let ann = TickAnnotations::default();
        assert_eq!(
            tee.on_tick(AnnotatedTick {
                frame: &f0,
                annotations: &ann,
            })
            .unwrap(),
            ControlFlow::Continue(())
        );
        let f1 = TickFrame {
            tick: 1,
            state: WorldSnapshot::default(),
            events: TransitionEvents { events: Vec::new() },
        };
        assert_eq!(
            tee.on_tick(AnnotatedTick {
                frame: &f1,
                annotations: &ann,
            })
            .unwrap(),
            ControlFlow::Break(())
        );
        // Finishing after Break must fail closed.
        let settlement = Settlement {
            teams: vec![
                TeamSettlement {
                    team_id: 0,
                    score: 0,
                    retained_contraptions: Vec::new(),
                },
                TeamSettlement {
                    team_id: 1,
                    score: 0,
                    retained_contraptions: Vec::new(),
                },
            ],
            formations: Vec::new(),
        };
        assert!(tee.on_finish(&Identities::default(), &settlement).is_err());
    }
}
