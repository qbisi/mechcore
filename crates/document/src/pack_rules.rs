//! Clean-room `ModPack` v2 rules schema, decimal-to-Q32 quantization,
//! compatibility ID/alias maps, and deterministic ID synthesis.
//!
//! Implements the runtime rules schema specified in `docs/spec/modpack/pack.md`,
//! `docs/spec/modpack/unit.md`, and `docs/spec/modpack/skills.md`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::Value;

use crate::behaviors::FsmMachineSpec;
use crate::economy::RoundSupply;
use crate::layout::Position;
use crate::skills::{ProductionLevel, SkillSlotRole, SkillSlotSpec, is_valid_skill_slug};
use crate::targets::{Category, UnitSize};

/// Current supported `ModPack` rules schema version.
pub const PACK_RULES_SCHEMA_VERSION: u32 = 2;

/// `2^32` as exact IEEE-754 `f64` for Q32.32 scaling.
const Q32_SCALE: f64 = 4_294_967_296.0;

/// Maximum magnitude in Q32.32 that fits safely in `i64`.
const Q32_MAX_ABS: f64 = 2_147_483_647.0;

// ============================================================================
// Serde helpers
// ============================================================================

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_false(v: &bool) -> bool {
    !*v
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_true(v: &bool) -> bool {
    *v
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_one_u32(v: &u32) -> bool {
    *v == 1
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_one_f64(v: &f64) -> bool {
    (*v - 1.0).abs() == 0.0
}

const fn default_true() -> bool {
    true
}

const fn default_one_u32() -> u32 {
    1
}

const fn default_one_f64() -> f64 {
    1.0
}

const fn default_schema_version() -> u32 {
    PACK_RULES_SCHEMA_VERSION
}

// ============================================================================
// Decimal -> Q32.32 Quantization
// ============================================================================

/// Validates that a JSON decimal field is finite.
///
/// # Errors
///
/// Returns an error if `v` is `NaN` or infinite.
pub fn validate_finite_f64(field: &str, v: f64) -> Result<f64, String> {
    if !v.is_finite() {
        return Err(format!("non-finite decimal value in `{field}`"));
    }
    Ok(v)
}

/// Converts a readable decimal rule value to a Q32.32 fixed-point integer by
/// scaling by `2^32` and truncating toward zero (`trunc(v * 2^32) as i64`).
///
/// # Errors
///
/// Returns an error if `v` is non-finite or overflows signed Q32.32.
#[allow(
    clippy::cast_possible_truncation,
    reason = "explicit range guard ensures scaled value fits in i64"
)]
pub fn decimal_to_q32_trunc(v: f64) -> Result<i64, String> {
    if !v.is_finite() || v.abs() > Q32_MAX_ABS {
        return Err(format!("decimal value {v} out of Q32.32 range"));
    }
    Ok((v * Q32_SCALE).trunc() as i64)
}

/// Converts a readable decimal rule value to a Q32.32 fixed-point integer by
/// scaling by `2^32` and rounding half away from zero (`round(v * 2^32) as i64`).
///
/// # Errors
///
/// Returns an error if `v` is non-finite or overflows signed Q32.32.
#[allow(
    clippy::cast_possible_truncation,
    reason = "explicit range guard ensures scaled value fits in i64"
)]
pub fn decimal_to_q32_round(v: f64) -> Result<i64, String> {
    if !v.is_finite() || v.abs() > Q32_MAX_ABS {
        return Err(format!("decimal value {v} out of Q32.32 range"));
    }
    Ok((v * Q32_SCALE).round() as i64)
}

/// Converts an integer metre or unit value to Q32.32 (`v << 32`).
#[must_use]
pub const fn int_to_q32(v: i64) -> i64 {
    v << 32
}

// ============================================================================
// ScalarOrByLevel<T>
// ============================================================================

/// Rule parameter declared either as a single level-independent value or a
/// 1-based level-indexed array (`[lv1, lv2, ...]`, clamped at the tail).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScalarOrByLevel<T> {
    Scalar(T),
    ByLevel(Vec<T>),
}

impl<T: Copy> ScalarOrByLevel<T> {
    /// Returns the value for 1-based `level`, clamping past the tail.
    #[must_use]
    pub fn at_level(&self, level: usize) -> Option<T> {
        match self {
            Self::Scalar(v) => Some(*v),
            Self::ByLevel(list) => {
                if list.is_empty() {
                    return None;
                }
                let idx = level.saturating_sub(1).min(list.len() - 1);
                Some(list[idx])
            }
        }
    }

    /// Returns the level-1 (or scalar) value.
    #[must_use]
    pub fn first(&self) -> Option<T> {
        self.at_level(1)
    }

    /// Returns whether all entries are present (non-empty for arrays).
    #[must_use]
    pub fn is_non_empty(&self) -> bool {
        match self {
            Self::Scalar(_) => true,
            Self::ByLevel(list) => !list.is_empty(),
        }
    }
}

// ============================================================================
// Root PackRules (ModPack v2)
// ============================================================================

/// Complete, merged, schema-validated `ModPack` v2 rules document.
///
/// Assembled either from a `rules/` directory tree or parsed directly from a
/// single merged `rules_file` / exported RPC catalog JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackRules {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Optional compatibility build identifier populated on export/inline JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    pub world: WorldSpec,
    pub units: BTreeMap<String, UnitSpec>,
    pub structures: BTreeMap<String, StructureSpec>,
    #[serde(default)]
    pub contraptions: BTreeMap<String, ContraptionSpec>,
    #[serde(default)]
    pub equipments: BTreeMap<String, EquipmentSpec>,
    #[serde(default)]
    pub specialists: BTreeMap<String, SpecialistSpec>,
    #[serde(default)]
    pub powers: BTreeMap<String, PowerSpec>,
    #[serde(default)]
    pub facility_actions: BTreeMap<String, FacilityActionSpec>,
    #[serde(default)]
    pub facility_upgrades: BTreeMap<String, FacilityUpgradeSpec>,
    pub maps: BTreeMap<String, MapSpec>,
    #[serde(default)]
    pub modes: BTreeMap<String, ModeRulesSpec>,
    /// Shared parameterized `behaviors_v2` templates (`rules/behaviors/<id>.json`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub behaviors: BTreeMap<String, FsmMachineSpec>,
}

impl PackRules {
    /// Parses and validates a merged `ModPack` v2 rules JSON string.
    ///
    /// # Errors
    ///
    /// Returns an error if JSON decoding or cross-table validation fails.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let rules: Self = serde_json::from_str(text)
            .map_err(|error| format!("invalid ModPack v2 rules JSON: {error}"))?;
        rules.validate()?;
        Ok(rules)
    }

    /// Returns the active match mode rules (`standard_1v1` if present, else the
    /// sole configured mode).
    #[must_use]
    pub fn primary_mode(&self) -> Option<&ModeRulesSpec> {
        self.modes.get("standard_1v1").or_else(|| {
            (self.modes.len() == 1)
                .then(|| self.modes.values().next())
                .flatten()
        })
    }

    /// Returns `true` if any shared behavior template or unit private behavior
    /// is declared in these rules.
    #[must_use]
    pub fn has_behaviors(&self) -> bool {
        !self.behaviors.is_empty() || self.units.values().any(|u| !u.behaviors.is_empty())
    }

    /// Returns the effective player territories for `map` (per-map override if
    /// present, otherwise `world.territories`).
    #[must_use]
    pub fn map_territories<'a>(&'a self, map: &'a MapSpec) -> &'a [PlayerTerritorySpec] {
        map.territories
            .as_deref()
            .unwrap_or(self.world.territories.as_slice())
    }

    /// Returns the effective tower placements for `map` (per-map override if
    /// present, otherwise `world.towers`).
    #[must_use]
    pub fn map_towers<'a>(&'a self, map: &'a MapSpec) -> &'a [MapTowerPlacement] {
        map.towers
            .as_deref()
            .unwrap_or(self.world.towers.as_slice())
    }

    /// Validates cross-table slug references, finite decimal ranges, and
    /// `skills.md` / `unit.md` invariants.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    #[allow(clippy::too_many_lines)]
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != PACK_RULES_SCHEMA_VERSION {
            return Err(format!(
                "unsupported pack rules schema_version {}, expected {PACK_RULES_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        if self.world.tick_rate == 0 {
            return Err("world.tick_rate must be > 0".to_owned());
        }
        if self.world.max_fight_ticks == 0 {
            return Err("world.max_fight_ticks must be > 0".to_owned());
        }
        if self.world.default_research_limit == 0 {
            return Err("world.default_research_limit must be > 0".to_owned());
        }
        let _ = decimal_to_q32_trunc(self.world.super_deployment.travel_time)?;
        let _ = decimal_to_q32_trunc(self.world.super_deployment.life_rate)?;
        let _ = decimal_to_q32_trunc(self.world.core_score_rates.support)?;
        let _ = decimal_to_q32_trunc(self.world.core_score_rates.rebirth)?;
        let _ = decimal_to_q32_trunc(self.world.core_score_rates.team_changed)?;
        let _ = decimal_to_q32_trunc(self.world.ground_fire.interval)?;
        let _ = decimal_to_q32_trunc(self.world.experience.assist_kill_exp_rate)?;
        let _ = decimal_to_q32_trunc(self.world.tower_destroyed_buff.move_speed_rate)?;
        let _ = decimal_to_q32_trunc(self.world.tower_destroyed_buff.damage_rate)?;
        let _ = decimal_to_q32_trunc(self.world.tower_destroyed_buff.amplify_damage_rate)?;
        for lvl in &self.world.tower_levels {
            if !is_valid_skill_slug(&lvl.loss_buff) {
                return Err(format!("invalid tower loss_buff slug {:?}", lvl.loss_buff));
            }
            let _ = decimal_to_q32_trunc(lvl.duration)?;
        }
        if self.world.tower_slots.is_empty() {
            return Err("world.tower_slots must not be empty".to_owned());
        }
        for slot in &self.world.tower_slots {
            match self.structures.get(slot) {
                Some(StructureSpec::Tower { .. }) => {}
                Some(StructureSpec::Fortification { .. }) => {
                    return Err(format!(
                        "world.tower_slots references fortification {slot:?}, expected kind \"tower\""
                    ));
                }
                None => {
                    return Err(format!(
                        "world.tower_slots references unknown structure {slot:?}"
                    ));
                }
            }
        }
        if self.units.is_empty() {
            return Err("pack rules must define at least one unit".to_owned());
        }
        if self.maps.is_empty() {
            return Err("pack rules must define at least one map".to_owned());
        }

        for (slug, unit) in &self.units {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid unit slug {slug:?}"));
            }
            if unit.formation.members == 0 {
                return Err(format!("unit {slug:?} formation.members must be > 0"));
            }
            validate_finite_f64("formation.footprint.width", unit.formation.footprint.width)?;
            validate_finite_f64("formation.footprint.depth", unit.formation.footprint.depth)?;
            if unit.deployable {
                let w = unit.formation.footprint.width;
                let d = unit.formation.footprint.depth;
                if w <= 0.0
                    || d <= 0.0
                    || (w - w.round()).abs() > 1e-9
                    || (d - d.round()).abs() > 1e-9
                {
                    return Err(format!(
                        "deployable unit {slug:?} formation.footprint ({w}, {d}) must be positive whole metres"
                    ));
                }
            }
            if !unit.core_score.is_non_empty() {
                return Err(format!("unit {slug:?} core_score must not be empty"));
            }
            validate_finite_f64("unit.collision_radius", unit.collision_radius)?;
            validate_finite_f64("unit.move_speed", unit.move_speed)?;
            validate_finite_f64("unit.rotate_speed", unit.rotate_speed)?;
            for (tech_slug, tech) in &unit.technologies {
                if !is_valid_skill_slug(tech_slug) {
                    return Err(format!(
                        "unit {slug:?} declares invalid technology slug {tech_slug:?}"
                    ));
                }
                for effect in &tech.effects {
                    effect.validate(self, &format!("unit {slug}.{tech_slug}"))?;
                }
            }
        }

        for (slug, structure) in &self.structures {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid structure slug {slug:?}"));
            }
            match structure {
                StructureSpec::Tower { radius, .. } => {
                    validate_finite_f64("tower.radius", *radius)?;
                }
                StructureSpec::Fortification {
                    segment_offsets,
                    radius,
                    rotate_speed,
                    ..
                } => {
                    if segment_offsets.is_empty() {
                        return Err(format!(
                            "fortification {slug:?} segment_offsets must not be empty"
                        ));
                    }
                    validate_finite_f64("fortification.radius", *radius)?;
                    validate_finite_f64("fortification.rotate_speed", *rotate_speed)?;
                }
            }
        }

        for (slug, contraption) in &self.contraptions {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid contraption slug {slug:?}"));
            }
            match contraption {
                ContraptionSpec::Shield { radius, .. } => {
                    let _ = decimal_to_q32_trunc(*radius)?;
                }
                ContraptionSpec::Missile {
                    trigger_range,
                    splash_radius,
                    speed,
                    buff,
                    ..
                } => {
                    let _ = decimal_to_q32_trunc(*trigger_range)?;
                    let _ = decimal_to_q32_trunc(*splash_radius)?;
                    let _ = decimal_to_q32_trunc(*speed)?;
                    if let Some(b) = buff {
                        b.validate(&format!("contraption {slug}"))?;
                    }
                }
                ContraptionSpec::Interceptor {
                    path_radius,
                    intercept,
                    ..
                } => {
                    validate_finite_f64("interceptor.path_radius", *path_radius)?;
                    intercept.validate(&format!("contraption {slug}"))?;
                }
            }
        }

        for (slug, equip) in &self.equipments {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid equipment slug {slug:?}"));
            }
            if let Some(filter) = &equip.filter {
                filter.validate(self, &format!("equipment {slug}"))?;
            }
            for effect in &equip.effects {
                effect.validate(self, &format!("equipment {slug}"))?;
            }
        }

        for (slug, spec) in &self.specialists {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid specialist slug {slug:?}"));
            }
            if let Some(filter) = &spec.filter {
                filter.validate(self, &format!("specialist {slug}"))?;
            }
            for effect in &spec.effects {
                effect.validate(self, &format!("specialist {slug}"))?;
            }
        }

        for (slug, power) in &self.powers {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid power slug {slug:?}"));
            }
            if !matches!(power.effect, PowerEffectSpec::DeploymentAction { .. })
                && power.deployment.is_none()
            {
                return Err(format!(
                    "power {slug:?} requires `deployment` for non-deployment_action effect"
                ));
            }
            power.effect.validate(self, &format!("power {slug}"))?;
        }

        for (slug, action) in &self.facility_actions {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid facility action slug {slug:?}"));
            }
            if let Some(filter) = &action.filter {
                filter.validate(self, &format!("facility_action {slug}"))?;
            }
            for effect in &action.effects {
                effect.validate(self, &format!("facility_action {slug}"))?;
            }
        }

        for (slug, upgrade) in &self.facility_upgrades {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid facility upgrade slug {slug:?}"));
            }
            if let Some(succ) = &upgrade.successor
                && !self.facility_upgrades.contains_key(succ)
            {
                return Err(format!(
                    "facility upgrade {slug:?} successor {succ:?} does not exist"
                ));
            }
            if let Some(power) = &upgrade.grants_power
                && !self.powers.contains_key(power)
            {
                return Err(format!(
                    "facility upgrade {slug:?} grants_power {power:?} does not exist"
                ));
            }
            for effect in &upgrade.effects {
                effect.validate(self, &format!("facility_upgrade {slug}"))?;
            }
        }

        for tower in &self.world.towers {
            if !matches!(
                self.structures.get(&tower.structure),
                Some(StructureSpec::Tower { .. })
            ) {
                return Err(format!(
                    "world.towers references non-tower structure {:?}",
                    tower.structure
                ));
            }
        }

        for (map_slug, map) in &self.maps {
            if !is_valid_skill_slug(map_slug) {
                return Err(format!("invalid map slug {map_slug:?}"));
            }
            let territories = self.map_territories(map);
            if territories.is_empty() {
                return Err(format!(
                    "map {map_slug:?} has no territories (neither per-map nor world.territories)"
                ));
            }
            let towers = self.map_towers(map);
            if towers.is_empty() {
                return Err(format!(
                    "map {map_slug:?} has no towers (neither per-map nor world.towers)"
                ));
            }
            for tower in towers {
                if !matches!(
                    self.structures.get(&tower.structure),
                    Some(StructureSpec::Tower { .. })
                ) {
                    return Err(format!(
                        "map {map_slug:?} tower references non-tower structure {:?}",
                        tower.structure
                    ));
                }
            }
        }

        for (mode_slug, mode) in &self.modes {
            let mut seen_grouped = BTreeSet::new();
            for (group_slug, members) in &mode.opening.specialist_groups {
                for member in members {
                    if !seen_grouped.insert(member.as_str()) {
                        return Err(format!(
                            "mode {mode_slug:?}: specialist {member:?} appears in multiple specialist_groups (including {group_slug:?})"
                        ));
                    }
                }
            }
            for (sc_slug, sc) in &mode.opening.scenarios {
                if !self.maps.contains_key(&sc.map) {
                    return Err(format!(
                        "mode {mode_slug:?} scenario {sc_slug:?} references unknown map {:?}",
                        sc.map
                    ));
                }
            }
            for (pool_slug, pool) in &mode.reinforcements.pools {
                if !pool.decline_supply.is_empty() && pool.decline_supply.len() != pool.rounds.len()
                {
                    return Err(format!(
                        "mode {mode_slug:?} pool {pool_slug:?}: decline_supply length must match rounds length"
                    ));
                }
                if pool.decline_supply.is_empty() {
                    for round in &pool.rounds {
                        if !mode.reinforcements.unit_decline_supply.contains_key(round) {
                            return Err(format!(
                                "mode {mode_slug:?} pool {pool_slug:?}: missing unit_decline_supply entry for round {round}"
                            ));
                        }
                    }
                }
            }
        }

        // Validate all inline skill_slots across units and fortifications.
        crate::skills::validate_pack_skills(self)?;

        Ok(())
    }

    /// Collects every distinct buff slug declared anywhere in these rules
    /// (world tower levels, inline unit/fortification skills, contraption
    /// missiles, powers, effects, and inline FSM self-buffs).
    #[must_use]
    pub fn collect_all_buff_slugs(&self) -> BTreeSet<String> {
        let mut slugs = BTreeSet::new();
        for lvl in &self.world.tower_levels {
            slugs.insert(lvl.loss_buff.clone());
        }

        for unit in self.units.values() {
            for slot in unit.skill_slots.values() {
                if let Some(skill) = &slot.skill {
                    for buff in skill.all_buffs() {
                        slugs.insert(buff.slug.clone());
                    }
                    if let crate::skills::SkillDelivery::ControlBeam { keeps_buffs, .. } =
                        &skill.delivery
                    {
                        for s in keeps_buffs {
                            slugs.insert(s.clone());
                        }
                    }
                }
            }
            for tech in unit.technologies.values() {
                record_effect_buff_slugs(&tech.effects, &mut slugs);
            }
            for machine in &unit.behaviors {
                for b in machine.all_self_buffs() {
                    slugs.insert(b.slug.clone());
                }
            }
        }
        for structure in self.structures.values() {
            if let StructureSpec::Fortification { skill_slots, .. } = structure {
                for slot in skill_slots.values() {
                    if let Some(skill) = &slot.skill {
                        for buff in skill.all_buffs() {
                            slugs.insert(buff.slug.clone());
                        }
                    }
                }
            }
        }
        for contraption in self.contraptions.values() {
            if let ContraptionSpec::Missile { buff: Some(b), .. } = contraption {
                slugs.insert(b.slug.clone());
            }
        }
        for equip in self.equipments.values() {
            record_effect_buff_slugs(&equip.effects, &mut slugs);
        }
        for spec in self.specialists.values() {
            record_effect_buff_slugs(&spec.effects, &mut slugs);
        }
        for action in self.facility_actions.values() {
            record_effect_buff_slugs(&action.effects, &mut slugs);
        }
        for upgrade in self.facility_upgrades.values() {
            record_effect_buff_slugs(&upgrade.effects, &mut slugs);
        }
        for power in self.powers.values() {
            match &power.effect {
                PowerEffectSpec::Damage { buff: Some(b), .. }
                | PowerEffectSpec::Terrain { buff: Some(b), .. }
                | PowerEffectSpec::Buff { buff: b, .. } => {
                    slugs.insert(b.slug.clone());
                }
                _ => {}
            }
        }
        for machine in self.behaviors.values() {
            for b in machine.all_self_buffs() {
                slugs.insert(b.slug.clone());
            }
        }
        slugs
    }

    /// Collects every distinct buff slug whose [`BuffSpec`] disables
    /// technology (`disable_technology == true`).
    #[must_use]
    pub fn collect_emp_buff_slugs(&self) -> BTreeSet<String> {
        let mut slugs = BTreeSet::new();

        for unit in self.units.values() {
            for slot in unit.skill_slots.values() {
                if let Some(skill) = &slot.skill {
                    for b in skill.all_buffs() {
                        record_emp_buff(b, &mut slugs);
                    }
                }
            }
            for tech in unit.technologies.values() {
                record_effect_emp_slugs(&tech.effects, &mut slugs);
            }
            for machine in &unit.behaviors {
                for b in machine.all_self_buffs() {
                    record_emp_buff(b, &mut slugs);
                }
            }
        }
        for structure in self.structures.values() {
            if let StructureSpec::Fortification { skill_slots, .. } = structure {
                for slot in skill_slots.values() {
                    if let Some(skill) = &slot.skill {
                        for b in skill.all_buffs() {
                            record_emp_buff(b, &mut slugs);
                        }
                    }
                }
            }
        }
        for contraption in self.contraptions.values() {
            if let ContraptionSpec::Missile { buff: Some(b), .. } = contraption {
                record_emp_buff(b, &mut slugs);
            }
        }
        for equip in self.equipments.values() {
            record_effect_emp_slugs(&equip.effects, &mut slugs);
        }
        for spec in self.specialists.values() {
            record_effect_emp_slugs(&spec.effects, &mut slugs);
        }
        for action in self.facility_actions.values() {
            record_effect_emp_slugs(&action.effects, &mut slugs);
        }
        for upgrade in self.facility_upgrades.values() {
            record_effect_emp_slugs(&upgrade.effects, &mut slugs);
        }
        for power in self.powers.values() {
            match &power.effect {
                PowerEffectSpec::Damage { buff: Some(b), .. }
                | PowerEffectSpec::Terrain { buff: Some(b), .. }
                | PowerEffectSpec::Buff { buff: b, .. } => record_emp_buff(b, &mut slugs),
                _ => {}
            }
        }
        for machine in self.behaviors.values() {
            for b in machine.all_self_buffs() {
                record_emp_buff(b, &mut slugs);
            }
        }
        slugs
    }
}

fn record_effect_buff_slugs(effects: &[Effect], slugs: &mut BTreeSet<String>) {
    for effect in effects {
        match effect {
            Effect::BuffTrigger(bt) => {
                slugs.insert(bt.buff.slug.clone());
                if let Some(t) = &bt.hit_terrain
                    && let Some(b) = &t.buff
                {
                    slugs.insert(b.slug.clone());
                }
            }
            Effect::BuffImmunity(bi) => {
                for s in &bi.ignored_buffs {
                    slugs.insert(s.clone());
                }
            }
            Effect::CombatModifier(CombatModifierEffect::SecondarySplash {
                buff: Some(b), ..
            }) => {
                slugs.insert(b.slug.clone());
            }
            Effect::CombatModifier(CombatModifierEffect::HitTerrain { terrain }) => {
                if let Some(b) = &terrain.buff {
                    slugs.insert(b.slug.clone());
                }
            }
            Effect::Behavior(beh) => {
                if let Some(terrain_val) = beh.params.get("terrain")
                    && let Some(buff_slug) = terrain_val
                        .get("buff")
                        .and_then(|b| b.get("slug"))
                        .and_then(Value::as_str)
                {
                    slugs.insert(buff_slug.to_owned());
                }
            }
            _ => {}
        }
    }
}

fn record_emp_buff(b: &BuffSpec, slugs: &mut BTreeSet<String>) {
    if b.disable_technology {
        slugs.insert(b.slug.clone());
    }
}

fn record_effect_emp_slugs(effects: &[Effect], slugs: &mut BTreeSet<String>) {
    for effect in effects {
        match effect {
            Effect::BuffTrigger(bt) => {
                record_emp_buff(&bt.buff, slugs);
                if let Some(t) = &bt.hit_terrain
                    && let Some(b) = &t.buff
                {
                    record_emp_buff(b, slugs);
                }
            }
            Effect::CombatModifier(CombatModifierEffect::SecondarySplash {
                buff: Some(b), ..
            }) => record_emp_buff(b, slugs),
            Effect::CombatModifier(CombatModifierEffect::HitTerrain { terrain }) => {
                if let Some(b) = &terrain.buff {
                    record_emp_buff(b, slugs);
                }
            }
            Effect::Behavior(beh) => {
                if let Some(terrain_val) = beh.params.get("terrain")
                    && let Some(buff_val) = terrain_val.get("buff")
                    && buff_val.get("disable_technology").and_then(Value::as_bool) == Some(true)
                    && let Some(slug) = buff_val.get("slug").and_then(Value::as_str)
                {
                    slugs.insert(slug.to_owned());
                }
            }
            _ => {}
        }
    }
}

// ============================================================================
// World Spec (rules/world.json)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldSpec {
    pub tick_rate: u32,
    pub max_fight_ticks: u32,
    pub default_research_limit: usize,
    pub super_deployment: SuperDeploymentSpec,
    pub core_score_rates: CoreScoreRatesSpec,
    pub ground_fire: GroundFireSpec,
    pub experience: ExperienceSpec,
    pub tower_slots: Vec<String>,
    pub tower_levels: Vec<TowerLevelSpec>,
    pub tower_destroyed_buff: TowerDestroyedBuffSpec,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub territories: Vec<PlayerTerritorySpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub towers: Vec<MapTowerPlacement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuperDeploymentSpec {
    pub travel_time: f64,
    pub life_rate: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreScoreRatesSpec {
    pub support: f64,
    pub rebirth: f64,
    pub team_changed: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroundFireSpec {
    pub damage: i64,
    pub interval: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperienceSpec {
    pub assist_kill_exp_rate: f64,
    pub assist_exp_range: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerLevelSpec {
    pub life: i64,
    pub loss_buff: String,
    pub duration: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TowerDestroyedBuffSpec {
    pub divide: i32,
    pub additive: bool,
    pub affects_structures: bool,
    pub move_speed_rate: f64,
    pub damage_rate: f64,
    pub amplify_damage_rate: f64,
}

// ============================================================================
// Entity Geometry & Unit Spec (rules/entities/units/<unit>.json)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Footprint {
    pub width: i64,
    pub depth: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitDomain {
    Ground,
    Air,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttackKind {
    Melee,
    Ranged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RvoSize {
    Xs,
    S,
    M,
    L,
    Xl,
    Xxl,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RvoConfig {
    pub outer_radius: f64,
    pub inner_radius: f64,
    pub size: RvoSize,
    pub collider_priority: i32,
    pub priority: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationFootprint {
    pub width: f64,
    pub depth: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationConfig {
    pub members: u32,
    pub slot_size: f64,
    pub footprint: FormationFootprint,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UndergroundConfig {
    pub enter: f64,
    pub exit: f64,
    pub exit_keep: f64,
    pub attack_range: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitPriceSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_supply: Option<i32>,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock_supply: i32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub wears_equipment: bool,
}

impl UnitPriceSpec {
    /// Returns the effective level-upgrade supply cost (`upgrade_supply` if
    /// specified, otherwise `supply / 2`).
    #[must_use]
    pub const fn effective_upgrade_supply(self) -> i32 {
        match self.upgrade_supply {
            Some(v) => v,
            None => self.supply / 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitExperienceSpec {
    pub upgrade_exp: Vec<i64>,
    pub loot_exp: Vec<i64>,
}

/// Shared weapon sub-structs referenced by [`crate::skills`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Magazine {
    pub capacity: u32,
    pub reload: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttackTargets {
    pub ground: bool,
    pub air: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttackTiming {
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub interval: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub interval_offset: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub prepare: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_point: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub backswing: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub cooling: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponMount {
    #[default]
    Default,
    MechBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeaponArc {
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub default: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepHitCap {
    pub radius: f64,
    pub hits: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplosionDamage {
    Attack,
    CurrentLife,
    MaxLife,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeadFire {
    pub life_time: f64,
    pub radius: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "unit flags mirror orthogonal ModPack v2 rules properties"
)]
pub struct UnitSpec {
    pub deployable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research_limit: Option<usize>,
    pub formation: FormationConfig,
    pub domain: UnitDomain,
    pub size: UnitSize,
    pub max_life: i64,
    pub collision_radius: f64,
    pub move_speed: f64,
    pub rotate_speed: f64,
    pub has_body: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub free_move: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mech_search: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underground: Option<UndergroundConfig>,
    pub rvo: RvoConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<UnitPriceSpec>,
    pub experience: UnitExperienceSpec,
    pub core_score: ScalarOrByLevel<i32>,
    pub skill_slots: BTreeMap<String, SkillSlotSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub technologies: BTreeMap<String, TechSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behaviors: Vec<FsmMachineSpec>,
}

impl UnitSpec {
    /// Returns the unit's main skill slot and inline skill, if valid.
    #[must_use]
    pub fn main_skill(&self) -> Option<(&str, &SkillSlotSpec, &crate::skills::SkillSpec)> {
        self.skill_slots
            .iter()
            .find(|(_, slot)| slot.role() == SkillSlotRole::Main)
            .and_then(|(id, slot)| Some((id.as_str(), slot, slot.skill.as_ref()?)))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub emp_immune: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

// ============================================================================
// Structures (rules/entities/structures/<slug>.json)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StructureSpec {
    Tower {
        footprint: Footprint,
        max_life: i64,
        exp: i64,
        radius: f64,
        collision_enabled: bool,
    },
    Fortification {
        footprint: Footprint,
        segment_offsets: Vec<f64>,
        recovers: i32,
        max_life: i64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        rotate_speed: f64,
        exp: i64,
        collider_priority: i32,
        radius: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        enable_block: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        affected_by_tower_buff: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        enable_search_target: bool,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        skill_slots: BTreeMap<String, SkillSlotSpec>,
    },
}

// ============================================================================
// Contraptions (rules/entities/contraptions/<slug>.json)
// ============================================================================

/// Semantic category of a battlefield contraption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContraptionKind {
    Shield,
    Missile,
    Interceptor,
}

impl ContraptionKind {
    /// Whether contraptions of this category occupy deployment collision space
    /// and align to the 10 m grid.
    #[must_use]
    pub const fn participates_in_deployment_collision(self) -> bool {
        matches!(self, Self::Interceptor)
    }

    /// Neutral human-readable category label for diagnostics.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Shield => "shield",
            Self::Missile => "missile",
            Self::Interceptor => "interceptor",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptSpec {
    pub attack: i64,
    pub range_min: f64,
    pub range_max: f64,
    pub prepare_time: f64,
    pub interval: f64,
    pub cooling_time: f64,
    pub rise_interval: f64,
    pub decline: f64,
    pub lower_limit: f64,
    pub rise: f64,
    pub probability: f64,
}

impl InterceptSpec {
    fn validate(&self, who: &str) -> Result<(), String> {
        for (name, v) in [
            ("range_min", self.range_min),
            ("range_max", self.range_max),
            ("prepare_time", self.prepare_time),
            ("interval", self.interval),
            ("cooling_time", self.cooling_time),
            ("rise_interval", self.rise_interval),
            ("decline", self.decline),
            ("lower_limit", self.lower_limit),
            ("rise", self.rise),
            ("probability", self.probability),
        ] {
            decimal_to_q32_trunc(v).map_err(|e| format!("{who}.{name}: {e}"))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "category", rename_all = "snake_case", deny_unknown_fields)]
#[allow(
    clippy::large_enum_variant,
    reason = "catalog contraption specs are loaded once per pack"
)]
pub enum ContraptionSpec {
    Shield {
        supply: i32,
        energy: i64,
        radius: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footprint: Option<Footprint>,
    },
    Missile {
        supply: i32,
        damage: i64,
        max_life: i64,
        trigger_range: f64,
        splash_radius: f64,
        speed: f64,
        interceptible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footprint: Option<Footprint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<BuffSpec>,
    },
    Interceptor {
        supply: i32,
        footprint: Footprint,
        max_life: i64,
        exp: i64,
        slot_size: f64,
        path_radius: f64,
        collider_priority: i32,
        intercept: InterceptSpec,
    },
}

impl ContraptionSpec {
    /// Returns the semantic [`ContraptionKind`].
    #[must_use]
    pub const fn kind(&self) -> ContraptionKind {
        match self {
            Self::Shield { .. } => ContraptionKind::Shield,
            Self::Missile { .. } => ContraptionKind::Missile,
            Self::Interceptor { .. } => ContraptionKind::Interceptor,
        }
    }

    /// Returns the deployment purchase cost.
    #[must_use]
    pub const fn supply(&self) -> i32 {
        match self {
            Self::Shield { supply, .. }
            | Self::Missile { supply, .. }
            | Self::Interceptor { supply, .. } => *supply,
        }
    }

    /// Returns the optional deployment footprint.
    #[must_use]
    pub const fn footprint(&self) -> Option<Footprint> {
        match self {
            Self::Shield { footprint, .. } | Self::Missile { footprint, .. } => *footprint,
            Self::Interceptor { footprint, .. } => Some(*footprint),
        }
    }

    /// Returns the shield radius in whole metres for shield contraptions.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "shield radii are small positive metre values"
    )]
    pub fn shield_radius_metres(&self) -> Option<i64> {
        match self {
            Self::Shield { radius, .. } => Some(radius.round() as i64),
            Self::Missile { .. } | Self::Interceptor { .. } => None,
        }
    }
}

// ============================================================================
// 4 Shared Specs: UnitFilter, BuffSpec, TerrainSpec, ProductionSpec
// ============================================================================

/// Semantic unit target filter replacing numeric target class codes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<UnitDomain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<UnitSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_kind: Option<AttackKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub non_unit: bool,
}

impl UnitFilter {
    /// Returns whether this filter has no restrictions (matches all units).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.domain.is_none()
            && self.size.is_none()
            && self.attack_kind.is_none()
            && self.units.is_empty()
            && !self.non_unit
    }

    /// Returns whether this filter checks the unit's air/ground domain.
    #[must_use]
    pub const fn by_domain(&self) -> bool {
        self.domain.is_some()
    }

    /// Evaluates AND-semantics against a unit's [`Category`].
    #[must_use]
    pub fn matches(&self, unit: &Category<'_>) -> bool {
        if self.non_unit {
            return false;
        }
        if let Some(domain) = self.domain {
            let matches_domain = match domain {
                UnitDomain::Ground => unit.ground,
                UnitDomain::Air => !unit.ground,
            };
            if !matches_domain {
                return false;
            }
        }
        if let Some(size) = self.size
            && unit.size != size
        {
            return false;
        }
        if let Some(kind) = self.attack_kind {
            let matches_kind = match kind {
                AttackKind::Melee => unit.melee,
                AttackKind::Ranged => !unit.melee,
            };
            if !matches_kind {
                return false;
            }
        }
        if !self.units.is_empty() && !self.units.iter().any(|slug| slug == unit.type_name) {
            return false;
        }
        true
    }

    fn validate(&self, rules: &PackRules, who: &str) -> Result<(), String> {
        for slug in &self.units {
            if !rules.units.contains_key(slug) {
                return Err(format!("{who}: filter references unknown unit {slug:?}"));
            }
        }
        Ok(())
    }
}

/// Stacking policy attached to a [`BuffSpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffStackingSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_param: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_stacks: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_condition: Option<String>,
}

/// On-death summon attached to a [`BuffSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffDeathSummonSpec {
    pub unit: String,
}

/// Duration of a [`BuffSpec`]: either `"permanent"` (persists until cleared)
/// or a finite non-negative duration in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BuffDuration {
    Permanent,
    Seconds(f64),
}

impl BuffDuration {
    /// Returns `true` when this buff has permanent duration.
    #[must_use]
    pub const fn is_permanent(self) -> bool {
        matches!(self, Self::Permanent)
    }

    /// Returns the finite duration in seconds, or `None` for `"permanent"`.
    #[must_use]
    pub const fn seconds(self) -> Option<f64> {
        match self {
            Self::Permanent => None,
            Self::Seconds(s) => Some(s),
        }
    }
}

impl Serialize for BuffDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Permanent => serializer.serialize_str("permanent"),
            Self::Seconds(s) => serializer.serialize_f64(s),
        }
    }
}

impl<'de> Deserialize<'de> for BuffDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = BuffDuration;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"permanent\" or a non-negative number of seconds")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v == "permanent" {
                    Ok(BuffDuration::Permanent)
                } else {
                    Err(E::custom(format!("expected \"permanent\", found {v:?}")))
                }
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                #[allow(clippy::cast_precision_loss, reason = "small duration integers")]
                Ok(BuffDuration::Seconds(v as f64))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                #[allow(clippy::cast_precision_loss, reason = "small duration integers")]
                Ok(BuffDuration::Seconds(v as f64))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(BuffDuration::Seconds(v))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Unified decimal buff/debuff specification shared across skills, effects,
/// powers, contraptions, and `behaviors_v2`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "buff flags are orthogonal catalog properties"
)]
pub struct BuffSpec {
    pub slug: String,
    pub duration: BuffDuration,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub step_time: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub debuff: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invincible: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_technology: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_recover: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub clear_on_emp: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_units: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub damage_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub amplify_damage_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub max_life_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub life_change_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub current_life_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub move_speed_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub move_speed_value: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_range_value: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_range_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub extra_attack_range_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stacking: Option<BuffStackingSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_death_summon: Option<BuffDeathSummonSpec>,
}

impl BuffSpec {
    pub(crate) fn validate(&self, who: &str) -> Result<(), String> {
        if !is_valid_skill_slug(&self.slug) {
            return Err(format!("{who}: invalid buff slug {:?}", self.slug));
        }
        if let BuffDuration::Seconds(secs) = self.duration
            && (!secs.is_finite() || secs < 0.0)
        {
            return Err(format!(
                "{who}: buff {:?} duration must be finite and >= 0",
                self.slug
            ));
        }
        if !self.step_time.is_finite() || self.step_time < 0.0 {
            return Err(format!(
                "{who}: buff {:?} step_time must be finite and >= 0",
                self.slug
            ));
        }
        for (name, val) in [
            ("damage_rate", self.damage_rate),
            ("amplify_damage_rate", self.amplify_damage_rate),
            ("max_life_rate", self.max_life_rate),
            ("life_change_rate", self.life_change_rate),
            ("current_life_rate", self.current_life_rate),
            ("move_speed_rate", self.move_speed_rate),
            ("move_speed_value", self.move_speed_value),
            ("attack_range_value", self.attack_range_value),
            ("attack_range_rate", self.attack_range_rate),
            ("extra_attack_range_rate", self.extra_attack_range_rate),
        ] {
            decimal_to_q32_trunc(val)
                .map_err(|e| format!("{who} buff {:?}.{name}: {e}", self.slug))?;
        }
        Ok(())
    }
}

/// Battlefield terrain kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainKind {
    Fire,
    Oil,
    Fog,
    Acid,
    Sandstorm,
}

/// Unified battlefield terrain specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainSpec {
    pub kind: TerrainKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_time: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_life_time: Option<f64>,
    #[serde(default = "default_one_u32", skip_serializing_if = "is_one_u32")]
    pub rounds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduce_damage_from_remote: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buff: Option<BuffSpec>,
}

impl TerrainSpec {
    pub(crate) fn validate(&self, who: &str) -> Result<(), String> {
        if let Some(b) = &self.buff {
            b.validate(who)?;
        }
        Ok(())
    }
}

/// Spawn offset in right/forward (`x`, `z`) metres for `ProductionSpec`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionOffsetXZ {
    pub x: f64,
    pub z: f64,
}

/// Unified unit production / summon specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionSpec {
    pub unit: String,
    pub level: ProductionLevel,
    pub max_batch: u32,
    pub max_alive: u32,
    pub per_time: u32,
    pub appear: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produce_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offsets: Vec<ProductionOffsetXZ>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub inherit_technology: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_life_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_damage_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summon_time: Option<f64>,
}

// ============================================================================
// 13 Unified Effect Primitives
// ============================================================================

/// Which skill channel(s) an effect applies to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectSkillScope {
    #[default]
    Main,
    AllSkills,
    Extra,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_skill_scope(v: &EffectSkillScope) -> bool {
    *v == EffectSkillScope::Main
}

/// Target ownership scope for `stat_modifiers`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModifierScope {
    #[default]
    SelfUnit,
    #[serde(rename = "self")]
    SelfExplicit,
    OtherAllies,
}

impl ModifierScope {
    #[must_use]
    pub const fn is_self(self) -> bool {
        matches!(self, Self::SelfUnit | Self::SelfExplicit)
    }
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_modifier_scope(v: &ModifierScope) -> bool {
    *v == ModifierScope::SelfUnit
}

/// Activation condition on an [`Effect`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectCondition {
    UnitSquadCountLe { max_squads: u32 },
}

/// Pure numeric stat modifier effect (`type: "stat_modifiers"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatModifiersEffect {
    #[serde(default, skip_serializing_if = "is_default_modifier_scope")]
    pub scope: ModifierScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_equipment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_scope: Option<EffectSkillScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<EffectCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_life_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_speed_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armor_add: Option<ScalarOrByLevel<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exp_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_reduce_rate_base: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_per_kill_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_attack_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_count_add: Option<ScalarOrByLevel<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_release_interval_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_scatter_radius_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_speed_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_life_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub inverse_lock_target: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shield_energy_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mine_damage_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flank_travel_time_rate: Option<ScalarOrByLevel<f64>>,
}

/// Targeting priority rule (`type: "targeting_rule"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetingRuleEffect {
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert_air_attack: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_air_attack: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_score_offset: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_score_offset: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_damage_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_damage_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_scope: Option<EffectSkillScope>,
}

/// Trigger mode for `buff_trigger`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTriggerMode {
    OnHit,
    Cycle,
    Around,
    OnBeHit,
    OnDamaged,
}

/// Cycle / aura query parameters for `buff_trigger`.
///
/// Omitting `domain` matches both ground and air units.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffTriggerCycle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<UnitDomain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_kind: Option<AttackKind>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_target_radius: bool,
}

impl BuffTriggerCycle {
    /// Returns `true` when all cycle parameters are absent/default.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.range.is_none()
            && self.delay.is_none()
            && self.interval.is_none()
            && self.domain.is_none()
            && self.attack_kind.is_none()
            && !self.include_target_radius
    }
}

/// Buff trigger effect (`type: "buff_trigger"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffTriggerEffect {
    pub trigger: BuffTriggerMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    #[serde(default = "default_one_f64", skip_serializing_if = "is_one_f64")]
    pub probability: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle: Option<BuffTriggerCycle>,
    pub buff: BuffSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_terrain: Option<TerrainSpec>,
}

/// Buff & control immunity effect (`type: "buff_immunity"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffImmunityEffect {
    #[serde(default, skip_serializing_if = "is_false")]
    pub permanent: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_buffs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_effect_kinds: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_control_beam: bool,
}

/// Production trigger mode for `production`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionTrigger {
    Periodic,
    OnEmerge,
    OnDeath,
}

/// Unit production / summon effect (`type: "production"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductionEffect {
    pub trigger: ProductionTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<ProductionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<ProductionLevel>,
}

/// Unit-mounted missile interception effect (`type: "intercept_missile"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptMissileEffect {
    pub attack: i64,
    pub range_min: f64,
    pub range_max: f64,
    pub prepare_time: f64,
    pub interval: f64,
    pub cooling_time: f64,
    pub rise_interval: f64,
    pub decline: f64,
    pub lower_limit: f64,
    pub rise: f64,
    pub probability: f64,
    pub weapon_count: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub preemptive: bool,
}

/// Combat hook modifiers (`type: "combat_modifier"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CombatModifierEffect {
    Lifesteal {
        multiplier: f64,
        #[serde(default, skip_serializing_if = "is_default_skill_scope")]
        skill_scope: EffectSkillScope,
    },
    Execute {
        threshold: ScalarOrByLevel<f64>,
        #[serde(default, skip_serializing_if = "is_false")]
        ignores_shield: bool,
    },
    PercentTargetLife {
        rate: f64,
        #[serde(default, skip_serializing_if = "is_default_skill_scope")]
        skill_scope: EffectSkillScope,
    },
    ChainHit {
        count: u32,
        damage_rate: f64,
        delay: f64,
        select_range: f64,
        preferred_range: f64,
        #[serde(default, skip_serializing_if = "is_default_skill_scope")]
        skill_scope: EffectSkillScope,
    },
    SecondarySplash {
        damage: i64,
        radius: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        hits_main_target: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        buffed: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        disables_technology: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<BuffSpec>,
    },
    HitTerrain {
        terrain: TerrainSpec,
    },
    ControlHeal {
        recovery_rate: f64,
        #[serde(default, skip_serializing_if = "is_default_skill_scope")]
        skill_scope: EffectSkillScope,
    },
    SweepOverride {
        slot: String,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        width_delta: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        length_delta: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        perpendicular: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        reverse: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        fixed_direction: bool,
    },
    RvoFormation {
        move_radius: f64,
        near_target_threshold: f64,
    },
}

/// Linked-group purpose (`damage_sharing` or `damage_scaling`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkedGroupPurpose {
    DamageSharing,
    DamageScaling,
}

/// Linked squad/unit group effect (`type: "linked_group"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkedGroupEffect {
    pub purpose: LinkedGroupPurpose,
    pub share_distance: ScalarOrByLevel<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_scope: Option<EffectSkillScope>,
}

/// Optional rebirth follow/re-formation parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebirthFollowSpec {
    pub follow_rate: f64,
    pub follow_rotate_rate: f64,
    pub follow_start_offset_range: [f64; 3],
    pub interval_from_center_z: f64,
    pub interval_x: f64,
    pub interval_z: f64,
    pub per_r: f64,
    pub random_offset_range: [f64; 3],
    pub speed_in_transfer: f64,
    pub transfer_distance_min: f64,
}

/// Rebirth effect (`type: "rebirth"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebirthEffect {
    pub unit: String,
    pub unit_count: u32,
    pub count: u32,
    pub cost_time: f64,
    pub rebirthing_time: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<RebirthFollowSpec>,
}

/// Deployment & global identity trait (`type: "deployment_trait"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentTraitKind {
    FreeRedeploy,
    ImportantUnit,
}

/// Priority tier when multiple `Effect::Behavior` bind the same template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorPriority {
    Tech,
    Equipment,
}

/// Parameterized `behaviors_v2` template binding (`type: "behavior"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorEffect {
    pub template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<BehaviorPriority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_scope: Option<EffectSkillScope>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

/// Unified orthogonal combat & deployment effect primitive (`skills.md`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(
    clippy::large_enum_variant,
    reason = "catalog effects are loaded once per pack and pattern-matched across crates"
)]
pub enum Effect {
    StatModifiers(StatModifiersEffect),
    TargetingRule(TargetingRuleEffect),
    BuffTrigger(BuffTriggerEffect),
    BuffImmunity(BuffImmunityEffect),
    PersonalShield {
        #[serde(default = "default_one_f64", skip_serializing_if = "is_one_f64")]
        life_rate: f64,
    },
    CarriedShield {
        energy: ScalarOrByLevel<i64>,
        radius: ScalarOrByLevel<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recover_time: Option<f64>,
    },
    Production(ProductionEffect),
    InterceptMissile(InterceptMissileEffect),
    CombatModifier(CombatModifierEffect),
    LinkedGroup(LinkedGroupEffect),
    Rebirth(RebirthEffect),
    DeploymentTrait {
        #[serde(rename = "trait")]
        trait_kind: DeploymentTraitKind,
    },
    Behavior(BehaviorEffect),
}

impl Effect {
    fn validate(&self, rules: &PackRules, who: &str) -> Result<(), String> {
        match self {
            Self::BuffTrigger(bt) => {
                bt.buff.validate(who)?;
                if let Some(t) = &bt.hit_terrain {
                    t.validate(who)?;
                }
            }
            Self::Production(prod) => match prod.trigger {
                ProductionTrigger::Periodic | ProductionTrigger::OnEmerge => {
                    let spec = prod.spec.as_ref().ok_or_else(|| {
                        format!("{who}: periodic/on_emerge production requires `spec`")
                    })?;
                    if !rules.units.contains_key(&spec.unit) {
                        return Err(format!(
                            "{who}: production references unknown unit {:?}",
                            spec.unit
                        ));
                    }
                }
                ProductionTrigger::OnDeath => {
                    let unit = prod
                        .unit
                        .as_deref()
                        .ok_or_else(|| format!("{who}: on_death production requires `unit`"))?;
                    if !rules.units.contains_key(unit) {
                        return Err(format!(
                            "{who}: on_death production references unknown unit {unit:?}"
                        ));
                    }
                }
            },
            Self::Rebirth(reb) => {
                if !rules.units.contains_key(&reb.unit) {
                    return Err(format!(
                        "{who}: rebirth references unknown unit {:?}",
                        reb.unit
                    ));
                }
            }
            Self::CombatModifier(CombatModifierEffect::SecondarySplash {
                buff: Some(b), ..
            }) => {
                b.validate(who)?;
            }
            Self::CombatModifier(CombatModifierEffect::HitTerrain { terrain }) => {
                terrain.validate(who)?;
            }
            Self::Behavior(beh) if !rules.behaviors.contains_key(&beh.template) => {
                return Err(format!(
                    "{who}: behavior references unknown template {:?}",
                    beh.template
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

// ============================================================================
// Tactics (rules/tactics/*.json)
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardEconomy {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default)]
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialistOpeningUnitSpec {
    pub unit: String,
    pub level: i32,
    pub unlock_round: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialistEconomySpec {
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub first_round_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_buy_count: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub equipment_slots: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unit_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub technology_supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub random_equipment: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_round: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub powers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_unit: Option<SpecialistOpeningUnitSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialistSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_core_hp: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub economy: Option<SpecialistEconomySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerCooldownSpec {
    pub initial: i32,
    pub spent: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentActionKind {
    Recovery,
    Redeploy,
    Training,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BattleSkillDeploymentSpec {
    pub positions: usize,
    pub shape: BattleSkillShapeSpec,
    pub map_rule: BattleSkillMapRuleSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tower_exclusion_radius: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BattleSkillShapeSpec {
    Circle { radius: i64 },
    RandomCircle { outer_radius: i64, radius: i64 },
    Line { width: i64, length: i64 },
    Path { width: i64, max_segment: i64 },
}

impl BattleSkillShapeSpec {
    /// Primary outer radius or line length in whole metres.
    #[must_use]
    pub const fn outer_span_metres(self) -> i64 {
        match self {
            Self::Circle { radius } => radius,
            Self::RandomCircle { outer_radius, .. } => outer_radius,
            Self::Line { length, .. } => length,
            Self::Path { width, .. } => width,
        }
    }

    /// Individual sub-effect radius (or line/path half-width) in whole metres.
    #[must_use]
    pub const fn sub_radius_metres(self) -> i64 {
        match self {
            Self::Circle { radius } | Self::RandomCircle { radius, .. } => radius,
            Self::Line { width, .. } | Self::Path { width, .. } => width,
        }
    }

    /// Whether this shape scatters sub-effects randomly inside an outer circle.
    #[must_use]
    pub const fn is_random_circle(self) -> bool {
        matches!(self, Self::RandomCircle { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BattleSkillMapRuleSpec {
    Overlap,
    Center,
    Contained,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "category", rename_all = "snake_case", deny_unknown_fields)]
pub enum PowerEffectSpec {
    Damage {
        damage: i64,
        count: u32,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        interval: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        crosses_shields: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        direct_hit: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<BuffSpec>,
    },
    Terrain {
        kind: TerrainKind,
        count: u32,
        #[serde(default = "default_one_u32", skip_serializing_if = "is_one_u32")]
        rounds: u32,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        interval: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        life_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        fire_life_time: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buff: Option<BuffSpec>,
    },
    Support {
        unit: String,
        max_count: u32,
        per_time: u32,
        appear: String,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        create_interval: f64,
    },
    Buff {
        #[serde(default, skip_serializing_if = "is_zero_i64")]
        shield_damage: i64,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
        buff: BuffSpec,
    },
    Shield {
        energy: i64,
        start_time: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_speed: f64,
        #[serde(default, skip_serializing_if = "is_zero_f64")]
        move_time: f64,
    },
    Waypoint,
    DeploymentAction {
        action: DeploymentActionKind,
    },
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

impl PowerEffectSpec {
    fn validate(&self, rules: &PackRules, who: &str) -> Result<(), String> {
        match self {
            Self::Damage { buff: Some(b), .. }
            | Self::Terrain { buff: Some(b), .. }
            | Self::Buff { buff: b, .. } => b.validate(who)?,
            Self::Support { unit, .. } if !rules.units.contains_key(unit) => {
                return Err(format!(
                    "{who}: support power references unknown unit {unit:?}"
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerSpec {
    pub cooldown: PowerCooldownSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardEconomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment: Option<BattleSkillDeploymentSpec>,
    pub effect: PowerEffectSpec,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacilityActionSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fight_visible: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mass_recruit: bool,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub granted: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub owed: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacilityUpgradeSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants_power: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

impl FacilityUpgradeSpec {
    /// Whether this upgrade is a chain upgrade granting an implicit officer.
    #[must_use]
    pub fn grants_chain_officer(&self) -> bool {
        self.grants_power.is_none() && !self.effects.is_empty()
    }
}

// ============================================================================
// Maps (rules/maps/<map>.json)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapRegionSpec {
    pub id: i32,
    pub x_min: i64,
    pub y_min: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerTerritorySpec {
    pub main_region: i32,
    pub regions: Vec<MapRegionSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapTowerPlacement {
    pub team: u32,
    pub structure: String,
    pub x: i64,
    pub z: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapCrystalSpec {
    pub x: i64,
    pub z: i64,
    pub radius: i64,
    pub collider_priority: i32,
    pub life: i64,
    pub strength: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub territories: Option<Vec<PlayerTerritorySpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub towers: Option<Vec<MapTowerPlacement>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crystals: Vec<MapCrystalSpec>,
}

// ============================================================================
// Modes (rules/modes/<mode>/{economy,opening,reinforcements}.json)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeRulesSpec {
    pub economy: EconomyModeSpec,
    pub opening: OpeningModeSpec,
    pub reinforcements: ReinforcementModeSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EconomyModeSpec {
    pub technology_repeat_step: i32,
    pub reinforce_decline: i32,
    pub round_supply: RoundSupply,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StarterSpec {
    pub units: Vec<String>,
    pub core_hp_delta: i32,
}

/// Shared default values inherited by [`ScenarioSpec`] entries that omit them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioDefaultsSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structure_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centers: Option<[Position; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub core_hp: Vec<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_round: Option<i32>,
}

impl ScenarioDefaultsSpec {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.structure_groups.is_empty()
            && self.centers.is_none()
            && self.core_hp.is_empty()
            && self.max_round.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioSpec {
    pub map: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_groups: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centers: Option<[Position; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_hp: Option<Vec<i32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_round: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningStructureSpec {
    pub structure: String,
    pub position: Position,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningModeSpec {
    pub default_scenario: String,
    pub starters: BTreeMap<String, StarterSpec>,
    pub specialist_groups: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "ScenarioDefaultsSpec::is_empty")]
    pub scenario_defaults: ScenarioDefaultsSpec,
    pub scenarios: BTreeMap<String, ScenarioSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub opening_structures: BTreeMap<String, Vec<OpeningStructureSpec>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupplyShareSpec {
    pub low: i32,
    pub high: i32,
    pub units: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementCardSpec {
    pub level: i32,
    pub earliest: i32,
    pub latest: i32,
    pub repeated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent_units: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply_share: Option<SupplyShareSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitCardSpec {
    pub slug: String,
    pub unit: String,
    pub squads: i32,
    pub level: i32,
    pub from_round: i32,
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub retired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitPoolSpec {
    pub rounds: Vec<i32>,
    /// Optional per-pool decline supply overrides aligned with `rounds`;
    /// when omitted, looked up from `ReinforcementModeSpec::unit_decline_supply`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decline_supply: Vec<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitCostSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock: i32,
    pub upgrade: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub tech_step: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub tech_cap: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcementModeSpec {
    pub ordinary_count: usize,
    pub unit_count: usize,
    pub cards: BTreeMap<String, ReinforcementCardSpec>,
    pub unit_cards: Vec<UnitCardSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unit_decline_supply: BTreeMap<i32, i32>,
    pub pools: BTreeMap<String, UnitPoolSpec>,
    pub weights: BTreeMap<i32, [i32; 4]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prevented: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unit_cost_overrides: BTreeMap<String, UnitCostSpec>,
}

// ============================================================================
// Compat Tables (compat/native_ids.json & compat/aliases.json)
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructureNativeIds {
    #[serde(default)]
    pub towers: BTreeMap<String, u32>,
    #[serde(default)]
    pub fortifications: BTreeMap<String, i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningGroupNativeIds {
    #[serde(default)]
    pub specialist_groups: BTreeMap<String, i32>,
    #[serde(default)]
    pub structure_groups: BTreeMap<String, i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyCompatIds {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub level_four_powers_extra: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_powers_extra: Vec<i32>,
}

/// Optional `compat/native_ids.json` mapping rules slugs to pinned numeric IDs
/// for byte-identical MCFR content hashes, external replay codes, and PRNG draw order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeIds {
    #[serde(default)]
    pub units: BTreeMap<String, u32>,
    #[serde(default)]
    pub technologies: BTreeMap<String, BTreeMap<String, i32>>,
    #[serde(default)]
    pub structures: StructureNativeIds,
    #[serde(default)]
    pub contraptions: BTreeMap<String, i32>,
    #[serde(default)]
    pub equipments: BTreeMap<String, i32>,
    #[serde(default)]
    pub specialists: BTreeMap<String, i32>,
    #[serde(default)]
    pub powers: BTreeMap<String, i32>,
    #[serde(default)]
    pub facility_actions: BTreeMap<String, i32>,
    #[serde(default)]
    pub facility_upgrades: BTreeMap<String, i32>,
    #[serde(default)]
    pub facility_upgrade_officers: BTreeMap<String, i32>,
    #[serde(default)]
    pub starters: BTreeMap<String, i32>,
    #[serde(default)]
    pub maps: BTreeMap<String, i32>,
    #[serde(default)]
    pub opening_groups: OpeningGroupNativeIds,
    #[serde(default)]
    pub unit_round_pools: BTreeMap<String, i32>,
    #[serde(default)]
    pub unit_cards: BTreeMap<String, i32>,
    #[serde(default)]
    pub buffs: BTreeMap<String, u32>,
    #[serde(default)]
    pub legacy: LegacyCompatIds,
}

/// Optional `compat/aliases.json` mapping historical entity slugs to current slugs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasesCatalog {
    #[serde(default)]
    pub units: BTreeMap<String, String>,
    #[serde(default)]
    pub technologies: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub equipments: BTreeMap<String, String>,
    #[serde(default)]
    pub specialists: BTreeMap<String, String>,
    #[serde(default)]
    pub powers: BTreeMap<String, String>,
    #[serde(default)]
    pub structures: BTreeMap<String, String>,
    #[serde(default)]
    pub contraptions: BTreeMap<String, String>,
    #[serde(default)]
    pub facility_upgrades: BTreeMap<String, String>,
    #[serde(default)]
    pub facility_actions: BTreeMap<String, String>,
    #[serde(default)]
    pub starters: BTreeMap<String, String>,
}

impl AliasesCatalog {
    #[must_use]
    pub fn unit<'a>(&'a self, name: &'a str) -> &'a str {
        self.units.get(name).map_or(name, String::as_str)
    }

    #[must_use]
    pub fn technology<'a>(&'a self, unit: &str, tech: &'a str) -> &'a str {
        self.technologies
            .get(unit)
            .and_then(|map| map.get(tech))
            .map_or(tech, String::as_str)
    }

    #[must_use]
    pub fn equipment<'a>(&'a self, name: &'a str) -> &'a str {
        self.equipments.get(name).map_or(name, String::as_str)
    }

    #[must_use]
    pub fn specialist<'a>(&'a self, name: &'a str) -> &'a str {
        self.specialists.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::specialist`] used by document migration code.
    #[must_use]
    pub fn officer<'a>(&'a self, name: &'a str) -> &'a str {
        self.specialist(name)
    }

    #[must_use]
    pub fn power<'a>(&'a self, name: &'a str) -> &'a str {
        self.powers.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::power`] used by document migration code.
    #[must_use]
    pub fn commander_skill<'a>(&'a self, name: &'a str) -> &'a str {
        self.power(name)
    }

    #[must_use]
    pub fn structure<'a>(&'a self, name: &'a str) -> &'a str {
        self.structures.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::structure`] used by document migration code.
    #[must_use]
    pub fn construction<'a>(&'a self, name: &'a str) -> &'a str {
        self.structure(name)
    }

    #[must_use]
    pub fn contraption<'a>(&'a self, name: &'a str) -> &'a str {
        self.contraptions.get(name).map_or(name, String::as_str)
    }

    #[must_use]
    pub fn facility_upgrade<'a>(&'a self, name: &'a str) -> &'a str {
        self.facility_upgrades
            .get(name)
            .map_or(name, String::as_str)
    }

    /// Alias for [`Self::facility_upgrade`] used by document migration code.
    #[must_use]
    pub fn blueprint<'a>(&'a self, name: &'a str) -> &'a str {
        self.facility_upgrade(name)
    }

    #[must_use]
    pub fn facility_action<'a>(&'a self, name: &'a str) -> &'a str {
        self.facility_actions.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::facility_action`] used by document migration code.
    #[must_use]
    pub fn energy_tower_skill<'a>(&'a self, name: &'a str) -> &'a str {
        self.facility_action(name)
    }

    #[must_use]
    pub fn starter<'a>(&'a self, name: &'a str) -> &'a str {
        self.starters.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::starter`] used by document migration code.
    #[must_use]
    pub fn advance_team<'a>(&'a self, name: &'a str) -> &'a str {
        self.starter(name)
    }
}

// ============================================================================
// Derived Semantic Bindings & Deterministic ID Resolution
// ============================================================================

/// Semantic rule bindings derived directly from `ModPack` v2 inline properties.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SemanticBindings {
    pub chain_blueprints: Vec<(i32, i32)>,
    pub mobility_equipments: Vec<i32>,
    pub mobility_techs: Vec<(i32, String)>,
    pub redeploy_skills: Vec<i32>,
    pub recovery_skills: Vec<i32>,
    pub training_skills: Vec<i32>,
    pub mass_recruit_skills: Vec<i32>,
    pub fight_visible_energy_tower_skills: Vec<i32>,
    pub standing_shield_skill: i32,
    pub standing_oil_skill: i32,
    pub default_research_limit: usize,
}

/// Complete resolved numeric IDs for every entity namespace of a compiled pack.
///
/// Uses explicit IDs from `compat/native_ids.json` when provided, or synthesizes
/// deterministic, collision-free positive integer IDs in sorted slug order when
/// omitted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedIds {
    pub units: BTreeMap<String, u32>,
    pub units_by_id: BTreeMap<u32, String>,
    pub towers: BTreeMap<String, u32>,
    pub fortifications: BTreeMap<String, i32>,
    pub contraptions: BTreeMap<String, i32>,
    pub buffs: BTreeMap<String, u32>,
    pub buffs_by_id: BTreeMap<u32, String>,
    pub technologies: BTreeMap<(String, String), i32>,
    pub technologies_by_id: BTreeMap<i32, (String, String)>,
    pub equipments: BTreeMap<String, i32>,
    pub specialists: BTreeMap<String, i32>,
    pub facility_upgrade_officers: BTreeMap<String, i32>,
    pub powers: BTreeMap<String, i32>,
    pub facility_actions: BTreeMap<String, i32>,
    pub facility_upgrades: BTreeMap<String, i32>,
    pub starters: BTreeMap<String, i32>,
    pub scenarios: BTreeMap<String, i32>,
    pub scenarios_by_id: BTreeMap<i32, String>,
    pub specialist_groups: BTreeMap<String, i32>,
    pub structure_groups: BTreeMap<String, i32>,
    pub unit_round_pools: BTreeMap<String, i32>,
    pub unit_cards: BTreeMap<String, i32>,
    pub legacy: LegacyCompatIds,
}

impl ResolvedIds {
    /// Resolves all entity IDs for `rules`, honoring `native_ids` when present
    /// and synthesizing collision-free deterministic IDs otherwise.
    ///
    /// # Errors
    ///
    /// Returns an error on duplicate IDs within a shared namespace or invalid
    /// numeric ranges.
    #[allow(clippy::too_many_lines)]
    pub fn resolve(rules: &PackRules, native: Option<&NativeIds>) -> Result<Self, String> {
        let mut out = Self {
            legacy: native.map(|n| n.legacy.clone()).unwrap_or_default(),
            ..Self::default()
        };

        // Independent dense namespaces
        out.units = resolve_u32_namespace("units", rules.units.keys(), native.map(|n| &n.units))?;
        for (slug, &id) in &out.units {
            out.units_by_id.insert(id, slug.clone());
        }

        let tower_slugs: Vec<&String> = rules
            .structures
            .iter()
            .filter_map(|(k, v)| matches!(v, StructureSpec::Tower { .. }).then_some(k))
            .collect();
        out.towers = resolve_u32_namespace(
            "structures.towers",
            tower_slugs.into_iter(),
            native.map(|n| &n.structures.towers),
        )?;

        let fort_slugs: Vec<&String> = rules
            .structures
            .iter()
            .filter_map(|(k, v)| matches!(v, StructureSpec::Fortification { .. }).then_some(k))
            .collect();
        out.fortifications = resolve_i32_namespace(
            "structures.fortifications",
            fort_slugs.into_iter(),
            native.map(|n| &n.structures.fortifications),
            1,
        )?;

        out.contraptions = resolve_i32_namespace(
            "contraptions",
            rules.contraptions.keys(),
            native.map(|n| &n.contraptions),
            1,
        )?;

        let all_buff_slugs = rules.collect_all_buff_slugs();
        out.buffs =
            resolve_u32_namespace("buffs", all_buff_slugs.iter(), native.map(|n| &n.buffs))?;
        for (slug, &id) in &out.buffs {
            out.buffs_by_id.insert(id, slug.clone());
        }

        // Technologies (globally unique across all units)
        {
            let mut used = BTreeSet::new();
            let mut next_id: i32 = 1;
            for (unit_slug, unit) in &rules.units {
                let native_unit_techs = native.and_then(|n| n.technologies.get(unit_slug));
                for tech_slug in unit.technologies.keys() {
                    let id = if let Some(&pinned) = native_unit_techs.and_then(|m| m.get(tech_slug))
                    {
                        pinned
                    } else {
                        while used.contains(&next_id) {
                            next_id += 1;
                        }
                        let assigned = next_id;
                        next_id += 1;
                        assigned
                    };
                    if !used.insert(id) {
                        return Err(format!(
                            "duplicate technology id {id} on {unit_slug}.{tech_slug}"
                        ));
                    }
                    out.technologies
                        .insert((unit_slug.clone(), tech_slug.clone()), id);
                    out.technologies_by_id
                        .insert(id, (unit_slug.clone(), tech_slug.clone()));
                }
            }
        }

        out.facility_actions = resolve_i32_namespace(
            "facility_actions",
            rules.facility_actions.keys(),
            native.map(|n| &n.facility_actions),
            1,
        )?;
        out.facility_upgrades = resolve_i32_namespace(
            "facility_upgrades",
            rules.facility_upgrades.keys(),
            native.map(|n| &n.facility_upgrades),
            1,
        )?;

        // Shared card/officer/opening ID space: keep synthesized IDs mutually
        // disjoint across specialists, facility_upgrade_officers,
        // starters, equipments, and powers so Economy.cards, Economy.officers,
        // Economy.advance_teams, and ReinforcementConfig.cards never collide.
        let mut shared_used = BTreeSet::new();
        let mut shared_next: i32 = 1;

        out.specialists = resolve_i32_shared(
            "specialists",
            rules.specialists.keys(),
            native.map(|n| &n.specialists),
            &mut shared_used,
            &mut shared_next,
        )?;
        let chain_upgrade_slugs: Vec<&String> = rules
            .facility_upgrades
            .iter()
            .filter_map(|(k, v)| v.grants_chain_officer().then_some(k))
            .collect();
        out.facility_upgrade_officers = resolve_i32_shared(
            "facility_upgrade_officers",
            chain_upgrade_slugs.into_iter(),
            native.map(|n| &n.facility_upgrade_officers),
            &mut shared_used,
            &mut shared_next,
        )?;
        out.equipments = resolve_i32_shared(
            "equipments",
            rules.equipments.keys(),
            native.map(|n| &n.equipments),
            &mut shared_used,
            &mut shared_next,
        )?;
        out.powers = resolve_i32_shared(
            "powers",
            rules.powers.keys(),
            native.map(|n| &n.powers),
            &mut shared_used,
            &mut shared_next,
        )?;

        if let Some(mode) = rules.primary_mode() {
            out.starters = resolve_i32_shared(
                "starters",
                mode.opening.starters.keys(),
                native.map(|n| &n.starters),
                &mut shared_used,
                &mut shared_next,
            )?;
            out.scenarios = resolve_i32_namespace(
                "maps",
                mode.opening.scenarios.keys(),
                native.map(|n| &n.maps),
                1,
            )?;
            for (slug, &id) in &out.scenarios {
                out.scenarios_by_id.insert(id, slug.clone());
            }
            out.specialist_groups = resolve_i32_namespace(
                "opening_groups.specialist_groups",
                mode.opening.specialist_groups.keys(),
                native.map(|n| &n.opening_groups.specialist_groups),
                1,
            )?;
            out.structure_groups = resolve_i32_namespace(
                "opening_groups.structure_groups",
                mode.opening.opening_structures.keys(),
                native.map(|n| &n.opening_groups.structure_groups),
                1,
            )?;
            out.unit_round_pools = resolve_i32_namespace(
                "unit_round_pools",
                mode.reinforcements.pools.keys(),
                native.map(|n| &n.unit_round_pools),
                1,
            )?;
            let unit_card_slugs: BTreeSet<&String> = mode
                .reinforcements
                .unit_cards
                .iter()
                .map(|c| &c.slug)
                .collect();
            out.unit_cards = resolve_i32_shared(
                "unit_cards",
                unit_card_slugs.into_iter(),
                native.map(|n| &n.unit_cards),
                &mut shared_used,
                &mut shared_next,
            )?;
        } else {
            out.scenarios =
                resolve_i32_namespace("maps", rules.maps.keys(), native.map(|n| &n.maps), 1)?;
            for (slug, &id) in &out.scenarios {
                out.scenarios_by_id.insert(id, slug.clone());
            }
        }

        Ok(out)
    }

    /// Resolves a buff slug to its numeric runtime buff ID.
    #[must_use]
    pub fn buff_id(&self, slug: &str) -> Option<u32> {
        self.buffs.get(slug).copied()
    }

    /// Resolves a numeric runtime buff ID to its canonical buff slug.
    #[must_use]
    pub fn buff_slug(&self, id: u32) -> Option<&str> {
        self.buffs_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a `(unit_slug, tech_slug)` pair to its numeric technology ID.
    #[must_use]
    pub fn technology_id(&self, unit_slug: &str, tech_slug: &str) -> Option<i32> {
        self.technologies
            .get(&(unit_slug.to_owned(), tech_slug.to_owned()))
            .copied()
    }

    /// Resolves a unit slug to its `u32` unit type ID.
    #[must_use]
    pub fn unit_id(&self, unit_slug: &str) -> Option<u32> {
        self.units.get(unit_slug).copied()
    }
}

fn resolve_u32_namespace<'a>(
    namespace: &str,
    slugs: impl Iterator<Item = &'a String>,
    native: Option<&BTreeMap<String, u32>>,
) -> Result<BTreeMap<String, u32>, String> {
    let sorted: BTreeSet<&String> = slugs.collect();
    let mut out = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut next_id: u32 = 1;
    // First register all pinned IDs so synthesized fallbacks skip them.
    if let Some(map) = native {
        for slug in &sorted {
            if let Some(&id) = map.get(*slug) {
                if !used.insert(id) {
                    return Err(format!("duplicate id {id} in native_ids.{namespace}"));
                }
                out.insert((*slug).clone(), id);
            }
        }
    }
    for slug in sorted {
        if out.contains_key(slug) {
            continue;
        }
        while used.contains(&next_id) {
            next_id += 1;
        }
        used.insert(next_id);
        out.insert(slug.clone(), next_id);
        next_id += 1;
    }
    Ok(out)
}

fn resolve_i32_namespace<'a>(
    namespace: &str,
    slugs: impl Iterator<Item = &'a String>,
    native: Option<&BTreeMap<String, i32>>,
    start: i32,
) -> Result<BTreeMap<String, i32>, String> {
    let mut used = BTreeSet::new();
    let mut next_id = start;
    resolve_i32_shared(namespace, slugs, native, &mut used, &mut next_id)
}

fn resolve_i32_shared<'a>(
    namespace: &str,
    slugs: impl Iterator<Item = &'a String>,
    native: Option<&BTreeMap<String, i32>>,
    used: &mut BTreeSet<i32>,
    next_id: &mut i32,
) -> Result<BTreeMap<String, i32>, String> {
    let sorted: BTreeSet<&String> = slugs.collect();
    let mut out = BTreeMap::new();
    if let Some(map) = native {
        for slug in &sorted {
            if let Some(&id) = map.get(*slug) {
                if !used.insert(id) {
                    return Err(format!("duplicate id {id} in native_ids.{namespace}"));
                }
                out.insert((*slug).clone(), id);
            }
        }
    }
    for slug in sorted {
        if out.contains_key(slug) {
            continue;
        }
        while used.contains(next_id) {
            *next_id += 1;
        }
        used.insert(*next_id);
        out.insert(slug.clone(), *next_id);
        *next_id += 1;
    }
    Ok(out)
}

/// Derives all [`SemanticBindings`] directly from `ModPack` v2 inline properties.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn derive_semantic_bindings(rules: &PackRules, ids: &ResolvedIds) -> SemanticBindings {
    let mut chain_blueprints: Vec<(i32, i32)> = rules
        .facility_upgrades
        .iter()
        .filter_map(|(slug, upg)| {
            if !upg.grants_chain_officer() {
                return None;
            }
            let upg_id = *ids.facility_upgrades.get(slug)?;
            let off_id = *ids.facility_upgrade_officers.get(slug)?;
            Some((upg_id, off_id))
        })
        .collect();
    chain_blueprints.sort_by_key(|(bp, _)| *bp);

    let mut mobility_equipments: Vec<i32> = rules
        .equipments
        .iter()
        .filter_map(|(slug, eq)| {
            let has_mobility = eq.effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::DeploymentTrait {
                        trait_kind: DeploymentTraitKind::FreeRedeploy
                    }
                )
            });
            has_mobility
                .then(|| ids.equipments.get(slug).copied())
                .flatten()
        })
        .collect();
    mobility_equipments.sort_unstable();

    let mut mobility_techs: Vec<(i32, String)> = Vec::new();
    for (unit_slug, unit) in &rules.units {
        for (tech_slug, tech) in &unit.technologies {
            let has_mobility = tech.effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::DeploymentTrait {
                        trait_kind: DeploymentTraitKind::FreeRedeploy
                    }
                )
            });
            if has_mobility && let Some(tid) = ids.technology_id(unit_slug, tech_slug) {
                mobility_techs.push((tid, unit_slug.clone()));
            }
        }
    }
    mobility_techs.sort();

    let mut redeploy_skills = Vec::new();
    let mut recovery_skills = ids.legacy.recovery_powers_extra.clone();
    let mut training_skills = Vec::new();
    let mut standing_shield_skill = 0;
    let mut standing_oil_skill = 0;
    for (slug, power) in &rules.powers {
        let Some(&pid) = ids.powers.get(slug) else {
            continue;
        };
        match power.effect {
            PowerEffectSpec::DeploymentAction { action } => match action {
                DeploymentActionKind::Redeploy => redeploy_skills.push(pid),
                DeploymentActionKind::Recovery => recovery_skills.push(pid),
                DeploymentActionKind::Training => training_skills.push(pid),
            },
            PowerEffectSpec::Shield { .. } => standing_shield_skill = pid,
            PowerEffectSpec::Terrain {
                kind: TerrainKind::Oil,
                ..
            } => standing_oil_skill = pid,
            _ => {}
        }
    }
    redeploy_skills.sort_unstable();
    recovery_skills.sort_unstable();
    recovery_skills.dedup();
    training_skills.sort_unstable();

    let mut mass_recruit_skills = Vec::new();
    let mut fight_visible_energy_tower_skills = Vec::new();
    for (slug, action) in &rules.facility_actions {
        let Some(&aid) = ids.facility_actions.get(slug) else {
            continue;
        };
        if action.mass_recruit {
            mass_recruit_skills.push(aid);
        }
        if action.fight_visible {
            fight_visible_energy_tower_skills.push(aid);
        }
    }
    mass_recruit_skills.sort_unstable();
    fight_visible_energy_tower_skills.sort_unstable();

    SemanticBindings {
        chain_blueprints,
        mobility_equipments,
        mobility_techs,
        redeploy_skills,
        recovery_skills,
        training_skills,
        mass_recruit_skills,
        fight_visible_energy_tower_skills,
        standing_shield_skill,
        standing_oil_skill,
        default_research_limit: rules.world.default_research_limit,
    }
}
