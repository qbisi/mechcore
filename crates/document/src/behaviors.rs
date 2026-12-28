//! Declarative finite-state machine (`behaviors_v2`) schema, validation, and
//! catalog binding for `ModPack` v2.
//!
//! Implements the `behaviors_v2` contract specified in
//! `docs/spec/modpack/fsm.md`:
//! - Shared parameterized templates live in `rules/behaviors/<template>.json`
//!   (`{ "machine": FsmMachineSpec }`, with optional `schema_version: 2` and
//!   optional `machine.id` defaulting to `<template>`).
//! - Unit-private machines live inline in `rules/entities/units/<unit>.json`'s
//!   `behaviors[]` array.
//! - Packs declaring any shared template or unit-private machine must list
//!   `"behaviors_v2"` in `pack.json`'s `capabilities`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::Value;

use crate::pack_rules::{BuffSpec, Effect, PackRules, decimal_to_q32_trunc};
use crate::skills::{SlotInitialState, SlotScheduling, SlotUnlock, is_valid_skill_slug};

/// Capability string required in `pack.json` when declaring `behaviors_v2`
/// templates or unit-private behaviors.
pub const BEHAVIORS_V2_CAPABILITY: &str = "behaviors_v2";

/// Current schema version for `rules/behaviors/<template>.json` files.
pub const BEHAVIORS_SCHEMA_VERSION: u32 = 2;

/// Maximum number of inline register slots per FSM instance.
pub const MAX_FSM_VARS: usize = 4;

/// Maximum number of states per FSM machine.
pub const MAX_FSM_STATES: usize = 32;

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_false(v: &bool) -> bool {
    !*v
}

const fn default_schema_version() -> u32 {
    BEHAVIORS_SCHEMA_VERSION
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_schema_version(v: &u32) -> bool {
    *v == BEHAVIORS_SCHEMA_VERSION
}

/// Wrapper document for one `rules/behaviors/<template>.json` template file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorTemplateFile {
    #[serde(
        default = "default_schema_version",
        skip_serializing_if = "is_default_schema_version"
    )]
    pub schema_version: u32,
    pub machine: FsmMachineSpec,
}

impl BehaviorTemplateFile {
    /// Parses and validates a single `rules/behaviors/<stem>.json` document.
    ///
    /// When `machine.id` is omitted and `expected_stem` is provided, `machine.id`
    /// defaults to `expected_stem`. When `machine.id` is explicitly set, it must
    /// match `expected_stem`.
    ///
    /// # Errors
    ///
    /// Returns an error if `schema_version != 2`, the machine fails validation,
    /// or an explicit `machine.id != expected_stem`.
    pub fn from_json(text: &str, expected_stem: Option<&str>) -> Result<Self, String> {
        let mut doc: Self = serde_json::from_str(text)
            .map_err(|error| format!("invalid behaviors_v2 template JSON: {error}"))?;
        if doc.schema_version != BEHAVIORS_SCHEMA_VERSION {
            return Err(format!(
                "unsupported behaviors schema_version {}, expected {BEHAVIORS_SCHEMA_VERSION}",
                doc.schema_version
            ));
        }
        if let Some(stem) = expected_stem {
            if doc.machine.id.is_empty() {
                stem.clone_into(&mut doc.machine.id);
            } else if doc.machine.id != stem {
                return Err(format!(
                    "behavior template file {stem:?} declares mismatched machine.id {:?}",
                    doc.machine.id
                ));
            }
        }
        doc.machine.validate(None)?;
        Ok(doc)
    }
}

/// Collected `behaviors_v2` templates and unit-private machines for a pack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BehaviorSet {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub templates: BTreeMap<String, FsmMachineSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unit_machines: BTreeMap<String, Vec<FsmMachineSpec>>,
}

impl Default for BehaviorSet {
    fn default() -> Self {
        Self {
            schema_version: BEHAVIORS_SCHEMA_VERSION,
            templates: BTreeMap::new(),
            unit_machines: BTreeMap::new(),
        }
    }
}

impl BehaviorSet {
    /// Collects all shared templates and unit-private machines from `rules`.
    ///
    /// # Errors
    ///
    /// Returns an error if any machine fails structural validation.
    pub fn from_rules(rules: &PackRules) -> Result<Self, String> {
        let mut unit_machines = BTreeMap::new();
        for (unit_slug, unit) in &rules.units {
            if !unit.behaviors.is_empty() {
                unit_machines.insert(unit_slug.clone(), unit.behaviors.clone());
            }
        }
        let set = Self {
            schema_version: BEHAVIORS_SCHEMA_VERSION,
            templates: rules.behaviors.clone(),
            unit_machines,
        };
        set.validate()?;
        Ok(set)
    }

    /// Returns `true` when neither shared templates nor unit-private machines
    /// are declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.templates.is_empty() && self.unit_machines.is_empty()
    }

    /// Validates all declared shared templates and unit-private machines
    /// standalone (without cross-checking unit slots).
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != BEHAVIORS_SCHEMA_VERSION {
            return Err(format!(
                "unsupported behaviors schema_version {}, expected {BEHAVIORS_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        let mut buff_bound = false;
        for (stem, machine) in &self.templates {
            if machine.id != *stem {
                return Err(format!(
                    "shared behavior template key {stem:?} does not match machine.id {:?}",
                    machine.id
                ));
            }
            if matches!(machine.bind, BehaviorBind::BuffSource)
                && std::mem::replace(&mut buff_bound, true)
            {
                return Err("duplicate buff_source binding".to_owned());
            }
            machine.validate(None)?;
        }
        for (unit_slug, list) in &self.unit_machines {
            let mut local_ids = BTreeSet::new();
            for machine in list {
                if !local_ids.insert(machine.id.as_str()) {
                    return Err(format!(
                        "unit {unit_slug:?}: duplicate private behavior id {:?}",
                        machine.id
                    ));
                }
                if matches!(machine.bind, BehaviorBind::BuffSource)
                    && std::mem::replace(&mut buff_bound, true)
                {
                    return Err("duplicate buff_source binding".to_owned());
                }
                machine.validate(Some(unit_slug))?;
            }
        }
        Ok(())
    }

    /// Validates and binds all behaviors against `rules`, checking slot
    /// bindings, `gated` / `locked` slot authorizers, and `Effect::Behavior`
    /// template references.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    #[allow(clippy::too_many_lines)]
    pub fn compile_for_rules(&self, rules: &PackRules) -> Result<CompiledBehaviorSet, String> {
        self.validate()?;

        // Check every Slot binding references an existing unit/slot.
        for machine in self.templates.values() {
            if let BehaviorBind::Slot { unit, slot } = &machine.bind
                && let Some(unit_slug) = unit
            {
                let unit_spec = rules.units.get(unit_slug).ok_or_else(|| {
                    format!(
                        "FSM {:?}: bound unit {unit_slug:?} does not exist in pack rules",
                        machine.id
                    )
                })?;
                if !unit_spec.skill_slots.contains_key(slot) {
                    return Err(format!(
                        "FSM {:?}: bound slot {unit_slug}.{slot} does not exist in pack rules",
                        machine.id
                    ));
                }
            }
        }
        for (unit_slug, list) in &self.unit_machines {
            let unit_spec = rules
                .units
                .get(unit_slug)
                .ok_or_else(|| format!("unit behaviors declared for unknown unit {unit_slug:?}"))?;
            for machine in list {
                if let BehaviorBind::Slot { unit, slot } = &machine.bind {
                    if let Some(explicit) = unit
                        && explicit != unit_slug
                    {
                        return Err(format!(
                            "unit {unit_slug:?} private FSM {:?}: bind.unit {explicit:?} does not match host unit",
                            machine.id
                        ));
                    }
                    if !unit_spec.skill_slots.contains_key(slot) {
                        return Err(format!(
                            "unit {unit_slug:?} private FSM {:?}: bound slot {slot:?} does not exist",
                            machine.id
                        ));
                    }
                }
            }
        }

        // Verify `gated` / `locked` slot invariants from `docs/spec/modpack/skills.md`:
        // - Every `gated` slot must bind exactly 1 `slot_start_check` authorizer.
        // - Every `locked` or `fsm_controlled` slot must have at least 1 bound FSM.
        let mut slot_permanent_preemptions: BTreeMap<(String, String), i64> = BTreeMap::new();
        for (unit_slug, unit) in &rules.units {
            let unit_private = self
                .unit_machines
                .get(unit_slug)
                .map_or(&[][..], Vec::as_slice);

            for (slot_id, slot) in &unit.skill_slots {
                // Collect templates referenced via Effect::Behavior on this slot's unlock tech.
                let tech_templates: Vec<&FsmMachineSpec> = match &slot.unlock {
                    SlotUnlock::Tech { tech } => unit
                        .technologies
                        .get(tech)
                        .map(|ts| {
                            ts.effects
                                .iter()
                                .filter_map(|e| match e {
                                    Effect::Behavior(beh) => self.templates.get(&beh.template),
                                    _ => None,
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    SlotUnlock::Always => Vec::new(),
                };

                let matching_slot_machines: Vec<&FsmMachineSpec> = self
                    .templates
                    .values()
                    .filter(|m| {
                        matches!(
                            &m.bind,
                            BehaviorBind::Slot { unit: Some(u), slot: s }
                                if u == unit_slug && s == slot_id
                        ) || matches!(
                            &m.bind,
                            BehaviorBind::Slot { unit: None, slot: s } if s == slot_id
                        )
                    })
                    .chain(unit_private.iter().filter(
                        |m| matches!(&m.bind, BehaviorBind::Slot { slot: s, .. } if s == slot_id),
                    ))
                    .chain(tech_templates)
                    .collect();

                if slot.initial_state == SlotInitialState::Gated {
                    let authorizers = matching_slot_machines
                        .iter()
                        .filter(|m| m.authorizes_slot_start())
                        .count();
                    if authorizers != 1 {
                        return Err(format!(
                            "unit {unit_slug:?} gated slot {slot_id:?}: must bind exactly 1 `slot_start_check` authorizer, found {authorizers}"
                        ));
                    }
                }
                if (slot.initial_state == SlotInitialState::Locked
                    || matches!(slot.scheduling, SlotScheduling::FsmControlled))
                    && matching_slot_machines.is_empty()
                {
                    return Err(format!(
                        "unit {unit_slug:?} slot {slot_id:?}: `locked`/`fsm_controlled` slot requires a bound FSM machine"
                    ));
                }

                for machine in matching_slot_machines {
                    if let Some(delay_q32) = machine.permanent_preemption_delay_q32() {
                        slot_permanent_preemptions
                            .entry((unit_slug.clone(), slot_id.clone()))
                            .or_insert(delay_q32);
                    }
                }
            }
        }

        // Collect all inline self-buffs and canonical machine IDs.
        let mut machine_ids = Vec::new();
        let mut self_buffs = Vec::new();
        for (id, machine) in &self.templates {
            machine_ids.push(id.clone());
            self_buffs.extend(machine.all_self_buffs().cloned());
        }
        for (unit_slug, list) in &self.unit_machines {
            for machine in list {
                machine_ids.push(format!("{unit_slug}.{}", machine.id));
                self_buffs.extend(machine.all_self_buffs().cloned());
            }
        }

        Ok(CompiledBehaviorSet {
            machine_ids,
            self_buffs,
            slot_permanent_preemptions,
        })
    }
}

/// Compiled summary of validated `behaviors_v2` machines on a [`crate::CompiledCatalog`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompiledBehaviorSet {
    pub machine_ids: Vec<String>,
    pub self_buffs: Vec<BuffSpec>,
    slot_permanent_preemptions: BTreeMap<(String, String), i64>,
}

impl CompiledBehaviorSet {
    /// Returns `true` when no FSM machines are compiled.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.machine_ids.is_empty()
    }

    /// Returns the sorted list of compiled machine identifiers for pack metadata.
    #[must_use]
    pub fn machine_ids(&self) -> &[String] {
        &self.machine_ids
    }

    /// Iterates every inline `apply_self_buff` declared across compiled machines.
    pub fn all_self_buffs(&self) -> impl Iterator<Item = &BuffSpec> {
        self.self_buffs.iter()
    }

    /// Returns `Some(transition_delay_q32)` if any compiled machine bound to
    /// `(unit_slug, slot_id)` acquires permanent main-slot preemption
    /// (`try_preempt { kind: "permanent" }`).
    #[must_use]
    pub fn slot_permanent_preemption(&self, unit_slug: &str, slot_id: &str) -> Option<i64> {
        self.slot_permanent_preemptions
            .get(&(unit_slug.to_owned(), slot_id.to_owned()))
            .copied()
    }
}

// ============================================================================
// Core behaviors_v2 AST (strict #[serde(deny_unknown_fields)])
// ============================================================================

/// Initial register value in `machine.vars`: integer or `"q32:<decimal>"`.
#[derive(Clone, Debug, PartialEq)]
pub enum VarInitSpec {
    Int(i64),
    Q32String(String),
}

impl VarInitSpec {
    fn validate(&self, var_name: &str) -> Result<i64, String> {
        match self {
            Self::Int(v) => Ok(*v),
            Self::Q32String(raw) => {
                let dec = raw.strip_prefix("q32:").ok_or_else(|| {
                    format!(
                        "var {var_name:?}: invalid string initializer {raw:?}, expected \"q32:<decimal>\""
                    )
                })?;
                let parsed: f64 = dec
                    .parse()
                    .map_err(|e| format!("var {var_name:?}: invalid q32 decimal {raw:?}: {e}"))?;
                decimal_to_q32_trunc(parsed)
            }
        }
    }
}

impl Serialize for VarInitSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Int(v) => serializer.serialize_i64(*v),
            Self::Q32String(s) => serializer.serialize_str(s),
        }
    }
}

impl<'de> Deserialize<'de> for VarInitSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = VarInitSpec;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an integer or \"q32:<decimal>\" string")
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(VarInitSpec::Int(v))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                i64::try_from(v)
                    .map(VarInitSpec::Int)
                    .map_err(|_| E::custom(format!("var init {v} overflows i64")))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(VarInitSpec::Q32String(v.to_owned()))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Numeric or expression value in `behaviors_v2` guards, actions, and overlays.
#[derive(Clone, Debug, PartialEq)]
pub enum ValueExprSpec {
    Int(i64),
    Float(f64),
    Expr(String),
}

impl ValueExprSpec {
    fn as_delay_q32(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v << 32),
            Self::Float(v) => decimal_to_q32_trunc(*v).ok(),
            Self::Expr(s) => s
                .strip_prefix("q32:")
                .and_then(|d| d.parse::<f64>().ok())
                .and_then(|v| decimal_to_q32_trunc(v).ok()),
        }
    }
}

impl Serialize for ValueExprSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Int(v) => serializer.serialize_i64(*v),
            Self::Float(v) => serializer.serialize_f64(*v),
            Self::Expr(s) => serializer.serialize_str(s),
        }
    }
}

impl<'de> Deserialize<'de> for ValueExprSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = ValueExprSpec;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a number or behaviors_v2 value expression string")
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(ValueExprSpec::Int(v))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                i64::try_from(v)
                    .map(ValueExprSpec::Int)
                    .map_err(|_| E::custom(format!("integer {v} overflows i64")))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                if !v.is_finite() {
                    return Err(E::custom("non-finite float in behavior expression"));
                }
                Ok(ValueExprSpec::Float(v))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ValueExprSpec::Expr(v.to_owned()))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Boolean literal or expression string (`param:<key>`, `scope:main`, `scope:extra`, `skill:*`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlagExprSpec {
    Literal(bool),
    Expr(String),
}

impl Serialize for FlagExprSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Literal(b) => serializer.serialize_bool(*b),
            Self::Expr(s) => serializer.serialize_str(s),
        }
    }
}

impl<'de> Deserialize<'de> for FlagExprSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = FlagExprSpec;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a boolean or behaviors_v2 flag expression string")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(FlagExprSpec::Literal(v))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(FlagExprSpec::Expr(v.to_owned()))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// A configured effect on the owner's equipped skills.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillEffect {
    Explosion,
}

/// Target skill slot addressed by a slot-control action (`"bound"`, `"main"`,
/// or any declared `slot_id` on the host unit).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FsmSlotTarget {
    Bound,
    Main,
    Named(String),
}

impl Serialize for FsmSlotTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bound => serializer.serialize_str("bound"),
            Self::Main => serializer.serialize_str("main"),
            Self::Named(slot) => serializer.serialize_str(slot),
        }
    }
}

impl<'de> Deserialize<'de> for FsmSlotTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "bound" => Ok(Self::Bound),
            "main" => Ok(Self::Main),
            other if is_valid_skill_slug(other) => Ok(Self::Named(raw)),
            _ => Err(de::Error::custom(format!(
                "invalid slot target {raw:?}: expected \"bound\", \"main\", or a valid slot_id"
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmPreemptKind {
    Transient,
    Permanent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTriggerKind {
    All,
    Around,
    Hit,
    BeHit,
    Damaged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTarget {
    Configured,
    Members,
    HitUnits,
    Attacker,
    DeferredAttacker,
    Owner,
}

/// `behaviors_v2` machine attachment mode (4 clean modes; zero legacy `tech_kind`/`sources`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorBind {
    Effect,
    Slot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        slot: String,
    },
    SkillEffect {
        effect: SkillEffect,
    },
    BuffSource,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmPhase {
    #[default]
    None,
    TickStart,
    AfterDeployment,
    AfterHitExpiry,
    AfterCollisions,
    PostTerrain,
    BeforeRepair,
    LateHealing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmInitialOrder {
    #[default]
    UnitId,
    TeamPosition,
    PositionId,
    Position,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmTarget {
    Nearest,
    Attack,
    MainTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmDistance {
    Edge2d,
    SignedEdge2d,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmDomain {
    Ground,
    Air,
    Base,
    Opposite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmEvent {
    Tick,
    FightStart,
    MidJoin,
    Death,
    FightEnd,
    FightEnding,
    TechDisable,
    TechEnable,
    BeforeTechApply,
    AfterTechRemove,
    MainAttackStarted,
    MainAttackPerformed,
    MainSkillReset,
    AttackPerformed,
    LifeChanged,
    Damaged,
    MainHit,
    LethalHit,
    RecentTargetDeath,
    FatalDamage,
    BeforeDeathExplosions,
    DeathEffect,
    SkillRelease,
    MoveEnterStarted,
    MoveExitStarted,
    MoveExitFinished,
    TimerFired,
    SlotStartCheck,
    SlotLeaveIdle,
    SlotEnterIdle,
    SlotBlowCommitted,
    SlotCycleCompleted,
    PreemptiveCheck,
    BuffTick,
    BuffHit,
    BuffCounter,
    BuffDamaged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmOverlayChannel {
    Unit,
    Skill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmOverlayStat {
    MaxLife,
    MoveSpeed,
    AmplifyDamage,
    Damage,
    AttackInterval,
    AttackRange,
    SplashRange,
    ProjectileSpeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmOverlayMode {
    Rate,
    Value,
    Meters,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmVisibility {
    Normal,
    Disappear,
    Stealth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmCmpOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    FpointGt,
    FpointGe,
    FpointLt,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsmOverlaySpec {
    pub channel: FsmOverlayChannel,
    pub stat: FsmOverlayStat,
    pub mode: FsmOverlayMode,
    pub value: ValueExprSpec,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HitHistorySpec {
    pub window: ValueExprSpec,
    pub main: FlagExprSpec,
    pub extra: FlagExprSpec,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "FSM state flags are orthogonal declarative behavior properties"
)]
pub struct FsmStateSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<FsmOverlaySpec>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub refresh_life_on_enter: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub refresh_life_on_exit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<FsmVisibility>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub motion_stop: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub export_elapsed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_history: Option<HitHistorySpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum FsmGuardSpec {
    All {
        guards: Vec<Self>,
    },
    Any {
        guards: Vec<Self>,
    },
    Not {
        guard: Box<Self>,
    },
    VarCmp {
        var: String,
        cmp: FsmCmpOp,
        rhs: ValueExprSpec,
    },
    TickMod {
        period: u64,
        offset: u64,
    },
    TechEnabled,
    FpointLifeRatioLe {
        ratio: ValueExprSpec,
    },
    TruncLifeRatioLe {
        ratio: ValueExprSpec,
    },
    LifeRatioLe {
        ratio: ValueExprSpec,
    },
    FlagIsTrue {
        flag: FlagExprSpec,
    },
    Alive,
    Invincible,
    BelowMaxLife,
    IsTravelling,
    NotTravelling,
    Underground,
    DamageGtZero,
    MainSearcherActive,
    HasEnemyInMainRange,
    HasTarget {
        target: FsmTarget,
    },
    DistanceCmp {
        target: FsmTarget,
        metric: FsmDistance,
        cmp: FsmCmpOp,
        rhs: ValueExprSpec,
    },
    PhysicalDomainIs {
        domain: FsmDomain,
    },
    CanPreempt,
    HasPermanentPreemption,
    MainAtRest,
    SlotTargetInRange,
    HasSlot {
        slot: String,
    },
    EventSlotIs {
        slot: String,
    },
    HasSkillEffect {
        effect: SkillEffect,
    },
    BoundMainSkill,
    SkillRegistered,
    DeathEffectsActive,
    BuffTriggerIs {
        trigger: BuffTriggerKind,
    },
    BuffDisablesTechnology,
    BuffSwitchable,
    BuffUnitOwned,
    OriginalTeam,
    BuffEnabled,
    BuffRepeats,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AreaDamageAmountSpec {
    Flat(ValueExprSpec),
    BasisMultiplier {
        basis: ValueExprSpec,
        multiplier: ValueExprSpec,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum FsmActionSpec {
    SetVar {
        var: String,
        value: ValueExprSpec,
    },
    AddVar {
        var: String,
        value: ValueExprSpec,
    },
    SubVar {
        var: String,
        value: ValueExprSpec,
    },
    ScheduleTimer {
        delay: ValueExprSpec,
        #[serde(default, skip_serializing_if = "is_false")]
        allow_dead: bool,
    },
    CancelTimers,
    RefreshLife,
    EnterMotionIdle,
    SetVisibility {
        visibility: FsmVisibility,
    },
    Conceal {
        visibility: FsmVisibility,
    },
    SetPhysicalDomain {
        domain: FsmDomain,
    },
    SetModifierDomain {
        domain: FsmDomain,
    },
    ReduceMoveExitTime {
        rate: ValueExprSpec,
    },
    ClearCommand,
    SetBodyEnabled {
        enabled: bool,
    },
    AuthorizeSlotStart,
    TryPreempt {
        kind: FsmPreemptKind,
    },
    ReleasePreemption,
    LockSlot {
        slot: FsmSlotTarget,
    },
    UnlockSlot {
        slot: FsmSlotTarget,
    },
    ResetSlot {
        slot: FsmSlotTarget,
    },
    SetMotionDriver {
        slot: FsmSlotTarget,
    },
    HealSelf {
        flat: ValueExprSpec,
        max_life_rate: ValueExprSpec,
    },
    HealArea {
        flat: ValueExprSpec,
        max_life_rate: ValueExprSpec,
        radius: ValueExprSpec,
        include_air: FlagExprSpec,
        include_enemies: FlagExprSpec,
        units_only: FlagExprSpec,
    },
    RestoreLife {
        max_life_rate: ValueExprSpec,
        ignore_disable: FlagExprSpec,
    },
    ShareTargetMaxLife {
        radius_m_by_level: ValueExprSpec,
        minimum: ValueExprSpec,
    },
    AreaDamage {
        damage: AreaDamageAmountSpec,
        radius: ValueExprSpec,
        include_allies: FlagExprSpec,
        scale_with_tower: FlagExprSpec,
        chain: FlagExprSpec,
    },
    QueueDeathEffect,
    SelfDestruct,
    CreateShield {
        radius: ValueExprSpec,
        energy: ValueExprSpec,
    },
    CreateTerrain {
        source: String,
        position: String,
    },
    ClearTerrain {
        radius_m: ValueExprSpec,
        #[serde(default, skip_serializing_if = "is_false")]
        add_collision_floor: bool,
        kinds: Value,
    },
    ApplyBuff {
        target: BuffTarget,
    },
    SetBuffEnabled {
        enabled: bool,
    },
    ApplySelfBuff {
        buff: BuffSpec,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsmTransitionSpec {
    pub on: FsmEvent,
    pub from: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<FsmGuardSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<FsmActionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsmMachineSpec {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub bind: BehaviorBind,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, VarInitSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    #[serde(default)]
    pub phase: FsmPhase,
    #[serde(default)]
    pub initial_order: FsmInitialOrder,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert_air_targeting: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_elapsed_var: Option<String>,
    pub initial: String,
    pub states: Vec<FsmStateSpec>,
    #[serde(default)]
    pub transitions: Vec<FsmTransitionSpec>,
}

impl FsmMachineSpec {
    /// Iterates every inline `apply_self_buff` declared on this machine.
    pub fn all_self_buffs(&self) -> impl Iterator<Item = &BuffSpec> {
        self.transitions.iter().flat_map(|tr| {
            tr.actions.iter().filter_map(|a| match a {
                FsmActionSpec::ApplySelfBuff { buff } => Some(buff),
                _ => None,
            })
        })
    }

    fn authorizes_slot_start(&self) -> bool {
        self.transitions.iter().any(|tr| {
            tr.on == FsmEvent::SlotStartCheck
                && tr
                    .actions
                    .iter()
                    .any(|a| matches!(a, FsmActionSpec::AuthorizeSlotStart))
        })
    }

    fn permanent_preemption_delay_q32(&self) -> Option<i64> {
        for tr in &self.transitions {
            if tr.actions.iter().any(|a| {
                matches!(
                    a,
                    FsmActionSpec::TryPreempt {
                        kind: FsmPreemptKind::Permanent
                    }
                )
            }) {
                let delay = tr
                    .actions
                    .iter()
                    .find_map(|a| match a {
                        FsmActionSpec::ScheduleTimer { delay, .. } => delay.as_delay_q32(),
                        _ => None,
                    })
                    .unwrap_or(0);
                return Some(delay);
            }
        }
        None
    }

    /// Validates machine structural invariants (`fsm.md`).
    pub(crate) fn validate(&self, unit_scope: Option<&str>) -> Result<(), String> {
        if !is_valid_skill_slug(&self.id) {
            return Err(format!("invalid FSM machine id {:?}", self.id));
        }
        let ctx = match unit_scope {
            Some(u) => format!("unit {u:?} FSM {:?}", self.id),
            None => format!("FSM {:?}", self.id),
        };
        if self.states.is_empty() || self.states.len() > MAX_FSM_STATES {
            return Err(format!(
                "{ctx}: states count {} must be in 1..={MAX_FSM_STATES}",
                self.states.len()
            ));
        }
        if self.vars.len() > MAX_FSM_VARS {
            return Err(format!(
                "{ctx}: vars count {} exceeds limit {MAX_FSM_VARS}",
                self.vars.len()
            ));
        }
        for (name, init) in &self.vars {
            let _ = init.validate(name).map_err(|e| format!("{ctx}: {e}"))?;
        }
        let mut state_names = BTreeSet::new();
        for st in &self.states {
            if st.name.trim().is_empty() || st.name == "*" {
                return Err(format!("{ctx}: invalid state name {:?}", st.name));
            }
            if !state_names.insert(st.name.as_str()) {
                return Err(format!("{ctx}: duplicate state {:?}", st.name));
            }
        }
        if !state_names.contains(self.initial.as_str()) {
            return Err(format!(
                "{ctx}: initial state {:?} is not declared",
                self.initial
            ));
        }
        if let Some(ev) = &self.export_elapsed_var
            && !self.vars.contains_key(ev)
        {
            return Err(format!(
                "{ctx}: export_elapsed_var {ev:?} is not declared in vars"
            ));
        }
        for (idx, tr) in self.transitions.iter().enumerate() {
            if tr.from.is_empty() {
                return Err(format!("{ctx}: transition #{idx} has empty `from` list"));
            }
            for src in &tr.from {
                if src != "*" && !state_names.contains(src.as_str()) {
                    return Err(format!(
                        "{ctx}: transition #{idx} references unknown `from` state {src:?}"
                    ));
                }
            }
            if let Some(dst) = &tr.to
                && !state_names.contains(dst.as_str())
            {
                return Err(format!(
                    "{ctx}: transition #{idx} references unknown `to` state {dst:?}"
                ));
            }
            for action in &tr.actions {
                if let FsmActionSpec::ApplySelfBuff { buff } = action {
                    buff.validate(&ctx)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_state_and_var_limits() {
        let bad_state = r#"{
            "schema_version": 2,
            "machine": {
                "id": "bad_state",
                "bind": { "kind": "effect" },
                "initial": "missing",
                "states": [{ "name": "ready" }],
                "transitions": []
            }
        }"#;
        let err = BehaviorTemplateFile::from_json(bad_state, Some("bad_state")).unwrap_err();
        assert!(err.contains("initial state"), "{err}");

        let bad_schema = r#"{
            "schema_version": 1,
            "machine": {
                "id": "v1_old",
                "bind": { "kind": "effect" },
                "initial": "ready",
                "states": [{ "name": "ready" }],
                "transitions": []
            }
        }"#;
        let err = BehaviorTemplateFile::from_json(bad_schema, Some("v1_old")).unwrap_err();
        assert!(
            err.contains("unsupported behaviors schema_version"),
            "{err}"
        );

        let too_many_vars = r#"{
            "schema_version": 2,
            "machine": {
                "id": "five_vars",
                "bind": { "kind": "effect" },
                "vars": {"a": 0, "b": 0, "c": 0, "d": 0, "e": 0},
                "initial": "ready",
                "states": [{ "name": "ready" }],
                "transitions": []
            }
        }"#;
        let err = BehaviorTemplateFile::from_json(too_many_vars, Some("five_vars")).unwrap_err();
        assert!(err.contains("exceeds limit"), "{err}");

        // Omitting `schema_version` and `machine.id` defaults cleanly from filename stem.
        let minimal = r#"{
            "machine": {
                "bind": { "kind": "effect" },
                "initial": "ready",
                "states": [{ "name": "ready" }],
                "transitions": []
            }
        }"#;
        let parsed = BehaviorTemplateFile::from_json(minimal, Some("auto_stem"))
            .expect("minimal behavior template parses");
        assert_eq!(parsed.schema_version, BEHAVIORS_SCHEMA_VERSION);
        assert_eq!(parsed.machine.id, "auto_stem");

        // Mismatched explicit `machine.id` is still rejected.
        let mismatched = r#"{
            "machine": {
                "id": "other_name",
                "bind": { "kind": "effect" },
                "initial": "ready",
                "states": [{ "name": "ready" }],
                "transitions": []
            }
        }"#;
        let err = BehaviorTemplateFile::from_json(mismatched, Some("auto_stem")).unwrap_err();
        assert!(err.contains("mismatched machine.id"), "{err}");
    }
}
