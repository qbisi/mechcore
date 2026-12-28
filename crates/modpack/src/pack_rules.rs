//! Clean-room `ModPack` v2 rules schema, decimal-to-Q32 quantization,
//! compatibility ID/alias maps, and deterministic ID synthesis.
//!
//! Implements the runtime rules schema specified in `docs/spec/modpack/pack.md`,
//! `docs/spec/modpack/unit.md`, and `docs/spec/modpack/skills.md`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::behaviors::{BehaviorEffect, BehaviorTemplateSpec};
use crate::skills::{SkillSlotRole, SkillSlotSpec, is_valid_skill_slug};
use crate::types::{Category, Position, RoundSupply, UnitSize};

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
fn is_zero_u32(v: &u32) -> bool {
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
fn is_one_f64(v: &f64) -> bool {
    (*v - 1.0).abs() == 0.0
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_one_u32(v: &u32) -> bool {
    *v == 1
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
    /// Optional compile-time typed combat behavior templates (`rules/behaviors/*.json`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub behaviors: BTreeMap<String, BehaviorTemplateSpec>,
    pub maps: BTreeMap<String, MapSpec>,
    #[serde(default)]
    pub modes: BTreeMap<String, ModeRulesSpec>,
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

        for (slug, tpl) in &self.behaviors {
            tpl.validate(slug)?;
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
                    effect.validate_with_templates(
                        &format!("unit {slug} technology {tech_slug}"),
                        &self.behaviors,
                    )?;
                    self.validate_effect_refs(
                        effect,
                        &format!("unit {slug} technology {tech_slug}"),
                    )?;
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
                effect.validate_with_templates(&format!("equipment {slug}"), &self.behaviors)?;
                self.validate_effect_refs(effect, &format!("equipment {slug}"))?;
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
                effect.validate_with_templates(&format!("specialist {slug}"), &self.behaviors)?;
                self.validate_effect_refs(effect, &format!("specialist {slug}"))?;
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
            if let Some(deployment) = &power.deployment {
                deployment.validate(&format!("power {slug}"))?;
            }
            power
                .effect
                .validate(&self.units, &format!("power {slug}"))?;
        }

        for (slug, action) in &self.facility_actions {
            if !is_valid_skill_slug(slug) {
                return Err(format!("invalid facility action slug {slug:?}"));
            }
            if let Some(filter) = &action.filter {
                filter.validate(self, &format!("facility_action {slug}"))?;
            }
            for effect in &action.effects {
                effect
                    .validate_with_templates(&format!("facility_action {slug}"), &self.behaviors)?;
                self.validate_effect_refs(effect, &format!("facility_action {slug}"))?;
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
                effect.validate_with_templates(
                    &format!("facility_upgrade {slug}"),
                    &self.behaviors,
                )?;
                self.validate_effect_refs(effect, &format!("facility_upgrade {slug}"))?;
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

    fn validate_effect_refs(&self, effect: &Effect, who: &str) -> Result<(), String> {
        match effect {
            Effect::BuffTrigger(trigger) => {
                if let Some(filter) = &trigger.filter {
                    filter.validate(self, who)?;
                }
                for excluded in &trigger.buff.exclude_units {
                    if !self.units.contains_key(excluded) {
                        return Err(format!(
                            "{who}: buff {:?} exclude_units references unknown unit {excluded:?}",
                            trigger.buff.slug
                        ));
                    }
                }
                if let Some(terrain) = &trigger.spawn_terrain {
                    for excluded in &terrain.buff.exclude_units {
                        if !self.units.contains_key(excluded) {
                            return Err(format!(
                                "{who}: terrain buff {:?} exclude_units references unknown unit {excluded:?}",
                                terrain.buff.slug
                            ));
                        }
                    }
                }
            }
            Effect::DamageRule(rule) => {
                if let DamageRuleAction::SecondarySplash {
                    apply_buff: Some(buff),
                    ..
                } = &rule.action
                {
                    for excluded in &buff.exclude_units {
                        if !self.units.contains_key(excluded) {
                            return Err(format!(
                                "{who}: secondary_splash buff {:?} exclude_units references unknown unit {excluded:?}",
                                buff.slug
                            ));
                        }
                    }
                }
            }
            Effect::Behavior(beh) => {
                let mut err = None;
                beh.visit_inline_buffs(|buff| {
                    if err.is_some() {
                        return;
                    }
                    for excluded in &buff.exclude_units {
                        if !self.units.contains_key(excluded) {
                            err = Some(format!(
                                "{who}: behavior buff {:?} exclude_units references unknown unit {excluded:?}",
                                buff.slug
                            ));
                            return;
                        }
                    }
                });
                if let Some(e) = err {
                    return Err(e);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Collects every distinct buff slug declared anywhere in these rules
    /// (world tower levels, inline unit/fortification skills, contraption
    /// missiles, powers, and unified `effects[]` buff triggers / immunities).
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
                collect_effect_buff_slugs(&tech.effects, &mut slugs);
            }
        }
        for equip in self.equipments.values() {
            collect_effect_buff_slugs(&equip.effects, &mut slugs);
        }
        for spec in self.specialists.values() {
            collect_effect_buff_slugs(&spec.effects, &mut slugs);
        }
        for action in self.facility_actions.values() {
            collect_effect_buff_slugs(&action.effects, &mut slugs);
        }
        for upgrade in self.facility_upgrades.values() {
            collect_effect_buff_slugs(&upgrade.effects, &mut slugs);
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
        for tpl in self.behaviors.values() {
            tpl.visit_buffs(|b| {
                slugs.insert(b.slug.clone());
            });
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
                collect_effect_emp_buff_slugs(&tech.effects, &mut slugs);
            }
        }
        for equip in self.equipments.values() {
            collect_effect_emp_buff_slugs(&equip.effects, &mut slugs);
        }
        for spec in self.specialists.values() {
            collect_effect_emp_buff_slugs(&spec.effects, &mut slugs);
        }
        for action in self.facility_actions.values() {
            collect_effect_emp_buff_slugs(&action.effects, &mut slugs);
        }
        for upgrade in self.facility_upgrades.values() {
            collect_effect_emp_buff_slugs(&upgrade.effects, &mut slugs);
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
        for tpl in self.behaviors.values() {
            tpl.visit_buffs(|b| record_emp_buff(b, &mut slugs));
        }
        for power in self.powers.values() {
            match &power.effect {
                PowerEffectSpec::Damage { buff: Some(b), .. }
                | PowerEffectSpec::Terrain { buff: Some(b), .. }
                | PowerEffectSpec::Buff { buff: b, .. } => record_emp_buff(b, &mut slugs),
                _ => {}
            }
        }
        slugs
    }
}

fn collect_effect_buff_slugs(effects: &[Effect], slugs: &mut BTreeSet<String>) {
    for effect in effects {
        match effect {
            Effect::BuffTrigger(trigger) => {
                slugs.insert(trigger.buff.slug.clone());
                if let Some(terrain) = &trigger.spawn_terrain {
                    slugs.insert(terrain.buff.slug.clone());
                }
            }
            Effect::BuffImmunity(immunity) => {
                for slug in &immunity.ignore_buff_slugs {
                    slugs.insert(slug.clone());
                }
            }
            Effect::DamageRule(rule) => {
                if let DamageRuleAction::SecondarySplash {
                    apply_buff: Some(buff),
                    ..
                } = &rule.action
                {
                    slugs.insert(buff.slug.clone());
                }
            }
            Effect::Behavior(beh) => {
                beh.visit_inline_buffs(|b| {
                    slugs.insert(b.slug.clone());
                });
            }
            _ => {}
        }
    }
}

fn collect_effect_emp_buff_slugs(effects: &[Effect], slugs: &mut BTreeSet<String>) {
    for effect in effects {
        match effect {
            Effect::BuffTrigger(trigger) => {
                record_emp_buff(&trigger.buff, slugs);
                if let Some(terrain) = &trigger.spawn_terrain {
                    record_emp_buff(&terrain.buff, slugs);
                }
            }
            Effect::DamageRule(rule) => {
                if let DamageRuleAction::SecondarySplash {
                    apply_buff: Some(buff),
                    ..
                } = &rule.action
                {
                    record_emp_buff(buff, slugs);
                }
            }
            Effect::Behavior(beh) => {
                beh.visit_inline_buffs(|b| record_emp_buff(b, slugs));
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

/// Optional Route 1 deployment-history initialization-order sensitivity tag on
/// a [`TechSpec`].
///
/// Preserves document-layer deployment normalization and history-warning
/// semantics independently of how the technology's combat runtime is modeled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TechInitOrder {
    /// Cloak activation whose research order relative to flank travel matters.
    Cloak,
    /// Domain-switching technology (`ground -> air` or `air -> ground`).
    DomainTransition,
    /// Terrain-clearing effect whose research order relative to flank travel matters.
    TerrainClear,
    /// Extra-weapon technology on an air unit that interacts with `DomainTransition`.
    ExtraWeapon,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechSpec {
    pub supply: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub emp_immune: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init_order: Option<TechInitOrder>,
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
    /// Validates finite Q32.32 quantization and semantic bounds for an
    /// interception profile.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        if self.attack <= 0 {
            return Err(format!("{who}.attack must be > 0"));
        }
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
        if self.range_min < 0.0 {
            return Err(format!("{who}.range_min must be >= 0"));
        }
        if self.range_max <= self.range_min {
            return Err(format!("{who}.range_max must be > range_min"));
        }
        if self.prepare_time < 0.0 {
            return Err(format!("{who}.prepare_time must be >= 0"));
        }
        if self.interval <= 0.0 {
            return Err(format!("{who}.interval must be > 0"));
        }
        if self.interval < self.prepare_time {
            return Err(format!("{who}.interval must be >= prepare_time"));
        }
        if self.cooling_time < 0.0 {
            return Err(format!("{who}.cooling_time must be >= 0"));
        }
        if self.rise_interval <= 0.0 {
            return Err(format!("{who}.rise_interval must be > 0"));
        }
        if !(0.0..=1.0).contains(&self.decline) {
            return Err(format!("{who}.decline must be in [0, 1]"));
        }
        if !(0.0..=1.0).contains(&self.lower_limit) || self.lower_limit <= 0.0 {
            return Err(format!("{who}.lower_limit must be in (0, 1]"));
        }
        if !(0.0..=1.0).contains(&self.rise) {
            return Err(format!("{who}.rise must be in [0, 1]"));
        }
        if !(0.0..=1.0).contains(&self.probability) {
            return Err(format!("{who}.probability must be in [0, 1]"));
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
// Shared Specs: UnitFilter, BuffSpec, TerrainKind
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

/// Unified decimal buff/debuff specification shared across skills, powers, and
/// contraptions.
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
        for slug in &self.exclude_units {
            if !is_valid_skill_slug(slug) {
                return Err(format!(
                    "{who}: buff {:?} invalid exclude_units slug {slug:?}",
                    self.slug
                ));
            }
        }
        if let Some(stacking) = &self.stacking {
            if let Some(cond) = stacking.condition.as_deref() {
                if !matches!(cond, "periodic_step" | "distance_moved") {
                    return Err(format!(
                        "{who}: buff {:?} unsupported stacking.condition {cond:?}",
                        self.slug
                    ));
                }
                if cond == "distance_moved" && stacking.condition_param.is_none() {
                    return Err(format!(
                        "{who}: buff {:?} distance_moved stacking requires condition_param",
                        self.slug
                    ));
                }
            }
            if let Some(param) = stacking.condition_param {
                validate_finite_f64("buff.stacking.condition_param", param)
                    .map_err(|e| format!("{who}: buff {:?} {e}", self.slug))?;
                if param <= 0.0
                    || decimal_to_q32_trunc(param)
                        .map_err(|e| format!("{who}: buff {:?} {e}", self.slug))?
                        <= 0
                {
                    return Err(format!(
                        "{who}: buff {:?} stacking.condition_param must quantize to > 0",
                        self.slug
                    ));
                }
            }
            if let Some(max) = stacking.max_stacks
                && max == 0
            {
                return Err(format!(
                    "{who}: buff {:?} stacking.max_stacks must be > 0",
                    self.slug
                ));
            }
            if let Some(reset) = stacking.reset_condition.as_deref()
                && reset != "on_projectile_hit"
            {
                return Err(format!(
                    "{who}: buff {:?} unsupported stacking.reset_condition {reset:?}",
                    self.slug
                ));
            }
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

// ============================================================================
// Unified Effect Primitives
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
    pub armor_add: Option<ScalarOrByLevel<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_speed_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exp_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_range_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_interval_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splash_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_attack_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_speed_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_count_add: Option<ScalarOrByLevel<i32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_release_interval_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_scatter_radius_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile_life_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flank_travel_time_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mine_damage_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shield_energy_rate: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_range_add: Option<ScalarOrByLevel<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_life_time_add: Option<ScalarOrByLevel<f64>>,
}

/// Target selection priority policy applied by [`TargetingRuleEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetPriority {
    /// Keep only in-range candidates tied for the highest current HP before scoring.
    HighestLife,
}

/// Generic targeting, air-attack toggle, domain bias, lock-target inversion,
/// and target priority modifier (`type: "targeting_rule"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetingRuleEffect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_scope: Option<EffectSkillScope>,
    /// Toggle/invert ability to attack airborne targets.
    #[serde(default, skip_serializing_if = "is_false")]
    pub toggle_air_attack: bool,
    /// Alongside `toggle_air_attack`, ensures air-attack capability is kept
    /// (`+1` contribution) even if another source removes or inverts it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_air_attack: bool,
    /// Toggle/invert the skill's target-lock behavior.
    #[serde(default, skip_serializing_if = "is_false")]
    pub inverse_lock_target: bool,
    /// Flat attack range addition (metres) when targeting airborne units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_range_add: Option<f64>,
    /// Flat attack range addition (metres) when targeting ground units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_range_add: Option<f64>,
    /// Distance score offset added to airborne candidates (metres; negative
    /// values reduce score and favor airborne targets, e.g. `-30`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_score_offset: Option<f64>,
    /// Distance score offset added to ground candidates (metres; negative
    /// values reduce score and favor ground targets, e.g. `-60`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_score_offset: Option<f64>,
    /// Additional damage rate applied only against airborne targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_damage_rate: Option<f64>,
    /// Additional damage rate applied only against ground targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_damage_rate: Option<f64>,
    /// Optional target selection priority mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<TargetPriority>,
}

/// Generic sweep-corridor geometry and direction override (`type: "sweep_override"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepOverrideEffect {
    /// Overrides whether the sweep runs perpendicular to the target line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perpendicular: Option<bool>,
    /// Reverses sweep direction when `true`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reverse: bool,
    /// Disables alternating sweep direction on even/odd attack counts when `true`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_direction_change: bool,
    /// Flat sweep length addition in metres.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub length_add: f64,
    /// Flat sweep width addition in metres.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub width_add: f64,
}

/// Deployment & static battlefield capability trait (`type: "deployment_trait"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentTraitKind {
    /// Allows free redeployment during the preparation phase.
    FreeRedeploy,
    /// Non-travelling units join their unit-type RVO avoidance group (`team = unit_type_id`)
    /// at battle start with default `team_radius = rvo.inner_radius`.
    RvoTeamGroup,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_skill_scope(v: &EffectSkillScope) -> bool {
    *v == EffectSkillScope::Main
}

/// Pipeline hook point where a [`DamageRuleEffect`] fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DamageRuleTrigger {
    /// Runs per target before normal damage resolution; may override and
    /// short-circuit normal damage calculation.
    OnPreDamage,
    /// Runs once after primary targets resolve with aggregate dealt/absorbed totals.
    OnDamageDealt,
    /// Runs after primary hit resolution and hit callbacks (per-hit or per-target follow-up).
    OnHit,
}

/// Target class filter for a [`DamageRuleEffect`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DamageTargetFilter {
    /// Applies to any target (units and structures).
    #[default]
    Any,
    /// Applies only to non-structure units (excluding towers, walls, and turrets).
    Unit,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_default_damage_target_filter(v: &DamageTargetFilter) -> bool {
    *v == DamageTargetFilter::Any
}

/// Optional guard predicate controlling when a [`DamageRuleEffect`] fires.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DamageRuleGuard {
    #[serde(default, skip_serializing_if = "is_default_damage_target_filter")]
    pub target_kind: DamageTargetFilter,
    /// When true, fires only on primary hits (not on secondary splash or chain hops).
    #[serde(default, skip_serializing_if = "is_false")]
    pub primary_only: bool,
    /// Optional exclusivity group: among active rules sharing the same group on
    /// one unit, only the highest-`priority` rule runs (never stacks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusivity_group: Option<String>,
    /// Priority within `exclusivity_group` (higher wins).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub priority: u32,
}

impl DamageRuleGuard {
    fn is_default(&self) -> bool {
        self.target_kind == DamageTargetFilter::Any
            && !self.primary_only
            && self.exclusivity_group.is_none()
            && self.priority == 0
    }
}

/// Orthogonal action executed when a [`DamageRuleEffect`] fires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DamageRuleAction {
    /// Heals the attacking unit for `trunc(total_dealt_and_absorbed * ratio)`,
    /// clamped to `max_life`.
    HealAttacker { ratio: f64 },
    /// Immediately kills a living target whose `current_life <= threshold(attacker_level)`,
    /// skipping normal hit damage calculation.
    Execute {
        threshold: ScalarOrByLevel<i64>,
        #[serde(default, skip_serializing_if = "is_false")]
        ignores_shield: bool,
    },
    /// Deals `trunc(remaining_life * rate)` sourceless damage to each living hit
    /// target, bypassing incoming damage multipliers and flat armor without
    /// emitting hit events or damage statistics.
    PercentRemainingLife { rate: f64 },
    /// Emits a secondary splash hit around the primary impact center after
    /// primary hit callbacks complete.
    SecondarySplash {
        #[serde(default)]
        damage: i64,
        splash_radius: f64,
        #[serde(default, skip_serializing_if = "is_false")]
        hits_main_target: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        affected_by_buff: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        apply_buff: Option<Box<BuffSpec>>,
    },
    /// Spawns ground fire at the primary impact center using the unit's
    /// summed ground-fire radius and lifetime stats.
    SpawnGroundFire {},
    /// Schedules delayed chain bounces from the impact position to nearby
    /// unignored enemy targets.
    ChainBounce {
        select_range: f64,
        preferred_range: f64,
        delay: f64,
        max_hops: u32,
        damage_rate_per_hop: f64,
    },
}

/// Declarative reactive damage-pipeline rule (`type: "damage_rule"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DamageRuleEffect {
    pub trigger: DamageRuleTrigger,
    #[serde(default, skip_serializing_if = "is_default_skill_scope")]
    pub skill_scope: EffectSkillScope,
    #[serde(default, skip_serializing_if = "DamageRuleGuard::is_default")]
    pub guard: DamageRuleGuard,
    pub action: DamageRuleAction,
}

impl DamageRuleEffect {
    /// Validates trigger/action compatibility and finite numeric bounds.
    ///
    /// # Errors
    ///
    /// Returns an error naming the violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        if let Some(group) = &self.guard.exclusivity_group
            && !is_valid_skill_slug(group)
        {
            return Err(format!(
                "{who}: damage_rule invalid exclusivity_group slug {group:?}"
            ));
        }
        match (&self.trigger, &self.action) {
            (DamageRuleTrigger::OnDamageDealt, DamageRuleAction::HealAttacker { ratio }) => {
                Self::validate_positive_q32(who, "damage_rule.action.ratio", *ratio)?;
            }
            (DamageRuleTrigger::OnPreDamage, DamageRuleAction::Execute { threshold, .. }) => {
                if !threshold.is_non_empty() {
                    return Err(format!(
                        "{who}: damage_rule execute threshold list must not be empty"
                    ));
                }
                match threshold {
                    ScalarOrByLevel::Scalar(v) if *v <= 0 => {
                        return Err(format!("{who}: damage_rule execute threshold must be > 0"));
                    }
                    ScalarOrByLevel::ByLevel(vs) if vs.iter().any(|&v| v <= 0) => {
                        return Err(format!(
                            "{who}: damage_rule execute threshold entries must all be > 0"
                        ));
                    }
                    _ => {}
                }
            }
            (DamageRuleTrigger::OnHit, DamageRuleAction::PercentRemainingLife { rate }) => {
                Self::validate_positive_q32(who, "damage_rule.action.rate", *rate)?;
                if *rate > 1.0 {
                    return Err(format!(
                        "{who}: damage_rule percent_remaining_life rate must be in (0, 1]"
                    ));
                }
            }
            (
                DamageRuleTrigger::OnHit,
                DamageRuleAction::SecondarySplash {
                    damage,
                    splash_radius,
                    apply_buff,
                    ..
                },
            ) => {
                if *damage < 0 {
                    return Err(format!(
                        "{who}: damage_rule secondary_splash damage must be >= 0"
                    ));
                }
                if *damage == 0 && apply_buff.is_none() {
                    return Err(format!(
                        "{who}: damage_rule secondary_splash with damage == 0 requires apply_buff"
                    ));
                }
                Self::validate_positive_q32(
                    who,
                    "damage_rule.action.splash_radius",
                    *splash_radius,
                )?;
                if let Some(buff) = apply_buff {
                    buff.validate(&format!("{who}.secondary_splash.apply_buff"))?;
                }
            }
            (DamageRuleTrigger::OnHit, DamageRuleAction::SpawnGroundFire {}) => {}
            (
                DamageRuleTrigger::OnHit,
                DamageRuleAction::ChainBounce {
                    select_range,
                    preferred_range,
                    delay,
                    max_hops,
                    damage_rate_per_hop,
                },
            ) => {
                Self::validate_chain_bounce(
                    who,
                    *select_range,
                    *preferred_range,
                    *delay,
                    *max_hops,
                    *damage_rate_per_hop,
                )?;
            }
            _ => {
                return Err(format!(
                    "{who}: damage_rule trigger {:?} is incompatible with action {:?}",
                    self.trigger, self.action
                ));
            }
        }
        Ok(())
    }

    fn validate_positive_q32(who: &str, field: &str, value: f64) -> Result<(), String> {
        validate_finite_f64(field, value).map_err(|e| format!("{who}: {e}"))?;
        if value <= 0.0 || decimal_to_q32_trunc(value).map_err(|e| format!("{who}: {e}"))? <= 0 {
            return Err(format!("{who}: {field} must quantize to > 0"));
        }
        Ok(())
    }

    fn validate_chain_bounce(
        who: &str,
        select_range: f64,
        preferred_range: f64,
        delay: f64,
        max_hops: u32,
        damage_rate_per_hop: f64,
    ) -> Result<(), String> {
        Self::validate_positive_q32(who, "damage_rule.action.select_range", select_range)?;
        validate_finite_f64("damage_rule.action.preferred_range", preferred_range)
            .map_err(|e| format!("{who}: {e}"))?;
        let _ = decimal_to_q32_trunc(preferred_range).map_err(|e| format!("{who}: {e}"))?;
        if preferred_range < 0.0 || preferred_range > select_range {
            return Err(format!(
                "{who}: damage_rule chain_bounce preferred_range must be in [0, select_range]"
            ));
        }
        Self::validate_positive_q32(who, "damage_rule.action.delay", delay)?;
        if max_hops == 0 || max_hops > 64 {
            return Err(format!(
                "{who}: damage_rule chain_bounce max_hops must be in 1..=64"
            ));
        }
        Self::validate_positive_q32(
            who,
            "damage_rule.action.damage_rate_per_hop",
            damage_rate_per_hop,
        )?;
        Ok(())
    }
}

/// Mode of operation for a [`SquadLinkEffect`] proximity group.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SquadLinkMode {
    /// Incoming damage on any member divides evenly across linked members.
    ShareDamage,
    /// Grants an additive attack-damage rate per linked partner (up to `max_group_size - 1`).
    ScaleDamage { damage_rate_per_link: f64 },
}

/// Proximity-linked squad coordination effect (`type: "squad_link"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SquadLinkEffect {
    /// Maximum edge-to-edge proximity distance in metres for linking peers.
    pub link_distance: f64,
    /// Optional cap on effective linked group size (`None` = unlimited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_group_size: Option<u32>,
    pub mode: SquadLinkMode,
}

impl SquadLinkEffect {
    /// Validates finite numeric bounds for a squad-link declaration.
    ///
    /// # Errors
    ///
    /// Returns an error naming the violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        validate_finite_f64("squad_link.link_distance", self.link_distance)
            .map_err(|e| format!("{who}: {e}"))?;
        if self.link_distance <= 0.0
            || decimal_to_q32_trunc(self.link_distance).map_err(|e| format!("{who}: {e}"))? <= 0
        {
            return Err(format!("{who}: squad_link link_distance must be > 0"));
        }
        if let Some(max) = self.max_group_size
            && max < 2
        {
            return Err(format!(
                "{who}: squad_link max_group_size must be >= 2 when specified"
            ));
        }
        if let SquadLinkMode::ScaleDamage {
            damage_rate_per_link,
        } = self.mode
        {
            validate_finite_f64("squad_link.mode.damage_rate_per_link", damage_rate_per_link)
                .map_err(|e| format!("{who}: {e}"))?;
            if damage_rate_per_link == 0.0
                || decimal_to_q32_trunc(damage_rate_per_link).map_err(|e| format!("{who}: {e}"))?
                    == 0
            {
                return Err(format!(
                    "{who}: squad_link scale_damage damage_rate_per_link must be non-zero"
                ));
            }
        }
        Ok(())
    }
}

/// Unit anti-missile interception capability (`type: "intercept_missile"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptMissileEffect {
    #[serde(flatten)]
    pub intercept: InterceptSpec,
    /// Number of independent interception weapon slots on the unit (default 1).
    #[serde(default = "default_one_u32", skip_serializing_if = "is_one_u32")]
    pub weapon_count: u32,
    /// When `true`, acquiring an interception lock preempts and locks the unit's
    /// main attack skill until the interception slot returns to idle.
    #[serde(default, skip_serializing_if = "is_false")]
    pub preemptive: bool,
}

impl InterceptMissileEffect {
    /// Validates the embedded interception profile and weapon slot count.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        self.intercept
            .validate(&format!("{who}.intercept_missile"))?;
        if self.weapon_count == 0 || self.weapon_count > 64 {
            return Err(format!(
                "{who}: intercept_missile weapon_count must be in 1..=64"
            ));
        }
        Ok(())
    }
}

/// Unit-attached physical shield effect (`type: "shield"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShieldEffect {
    /// Unit-local energy buffer absorbing entire positive hits before HP.
    Personal {
        /// Fraction of unit `max_life` granted as initial shield energy (`> 0`).
        life_rate: f64,
        /// Override priority when multiple personal shields attach (higher wins).
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        priority: u32,
    },
    /// Moving spherical battlefield dome shield carried by the host unit.
    CarriedDome {
        /// Sphere radius in metres (`> 0`).
        radius: f64,
        /// Initial/maximum shield energy (scalar or 1-based level curve, all `> 0`).
        energy: ScalarOrByLevel<i64>,
        /// Optional regeneration delay in seconds after breaking (`> 0` when present).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recover_time: Option<f64>,
        /// Override priority when multiple carried domes attach (higher wins).
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        priority: u32,
    },
}

impl ShieldEffect {
    /// Validates finite numeric bounds and positive dimensions/energies.
    ///
    /// # Errors
    ///
    /// Returns an error naming the violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        match self {
            Self::Personal { life_rate, .. } => {
                validate_finite_f64("shield.life_rate", *life_rate)
                    .map_err(|e| format!("{who}: {e}"))?;
                if *life_rate <= 0.0
                    || decimal_to_q32_trunc(*life_rate).map_err(|e| format!("{who}: {e}"))? <= 0
                {
                    return Err(format!("{who}: shield life_rate must quantize to > 0"));
                }
            }
            Self::CarriedDome {
                radius,
                energy,
                recover_time,
                ..
            } => {
                validate_finite_f64("shield.radius", *radius).map_err(|e| format!("{who}: {e}"))?;
                if *radius <= 0.0
                    || decimal_to_q32_trunc(*radius).map_err(|e| format!("{who}: {e}"))? <= 0
                {
                    return Err(format!("{who}: shield radius must quantize to > 0"));
                }
                if !energy.is_non_empty() {
                    return Err(format!("{who}: shield energy list must not be empty"));
                }
                match energy {
                    ScalarOrByLevel::Scalar(v) => {
                        if *v <= 0 || i32::try_from(*v).is_err() {
                            return Err(format!("{who}: shield energy must be in 1..=i32::MAX"));
                        }
                    }
                    ScalarOrByLevel::ByLevel(vs) => {
                        if vs.iter().any(|&v| v <= 0 || i32::try_from(v).is_err()) {
                            return Err(format!(
                                "{who}: shield energy entries must all be in 1..=i32::MAX"
                            ));
                        }
                    }
                }
                if let Some(secs) = recover_time {
                    validate_finite_f64("shield.recover_time", *secs)
                        .map_err(|e| format!("{who}: {e}"))?;
                    if *secs <= 0.0
                        || decimal_to_q32_trunc(*secs).map_err(|e| format!("{who}: {e}"))? <= 0
                    {
                        return Err(format!("{who}: shield recover_time must quantize to > 0"));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Trigger lifecycle point for a [`BuffTriggerEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTriggerKind {
    /// Fires when the host unit's attack strikes a target (direct, projectile,
    /// laser, sweep, or control beam).
    OnHit,
    /// Fires when the host unit is struck by an enemy unit's attack or control beam.
    OnBeHit,
    /// Fires once at battle start (or on arrival for travelling units), optionally
    /// after `delay` seconds.
    OnBattleStart,
    /// Fires repeatedly while the host is alive (either every tick after startup
    /// when `continuous == true`, or every `interval` seconds).
    Periodic,
}

/// Target ownership selection for a [`BuffTriggerEffect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuffTargetScope {
    /// Host unit itself.
    #[serde(rename = "self")]
    SelfUnit,
    /// Allied units in range, excluding the host unit.
    OtherAllies,
    /// Allied units in range, including the host unit.
    AlliesAndSelf,
    /// Opposing units (struck targets on `on_hit`, attacker on `on_be_hit`, or
    /// enemy units in range on `on_battle_start` / `periodic`).
    Enemies,
}

/// Circular buff-zone terrain spawned at a hit center by a [`BuffTriggerEffect`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffTerrainSpec {
    pub kind: TerrainKind,
    pub radius: f64,
    pub life_time: f64,
    pub buff: BuffSpec,
}

impl BuffTerrainSpec {
    /// Validates finite positive radius, lifetime, and embedded buff spec.
    ///
    /// # Errors
    ///
    /// Returns an error naming the violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        validate_finite_f64("buff_trigger.spawn_terrain.radius", self.radius)
            .map_err(|e| format!("{who}: {e}"))?;
        if self.radius <= 0.0
            || decimal_to_q32_trunc(self.radius).map_err(|e| format!("{who}: {e}"))? <= 0
        {
            return Err(format!(
                "{who}: buff_trigger.spawn_terrain.radius must quantize to > 0"
            ));
        }
        validate_finite_f64("buff_trigger.spawn_terrain.life_time", self.life_time)
            .map_err(|e| format!("{who}: {e}"))?;
        if self.life_time <= 0.0
            || decimal_to_q32_trunc(self.life_time).map_err(|e| format!("{who}: {e}"))? <= 0
        {
            return Err(format!(
                "{who}: buff_trigger.spawn_terrain.life_time must quantize to > 0"
            ));
        }
        self.buff.validate(&format!("{who}.spawn_terrain"))
    }
}

/// Declarative buff application trigger (`type: "buff_trigger"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuffTriggerEffect {
    pub trigger: BuffTriggerKind,
    pub target: BuffTargetScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<UnitFilter>,
    #[serde(default = "default_one_f64", skip_serializing_if = "is_one_f64")]
    pub probability: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_target_radius: bool,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub delay: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub interval: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub continuous: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub queued: bool,
    pub buff: BuffSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_terrain: Option<BuffTerrainSpec>,
}

impl BuffTriggerEffect {
    /// Validates trigger/target/timing compatibility and finite numeric bounds.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        validate_finite_f64("buff_trigger.probability", self.probability)
            .map_err(|e| format!("{who}: {e}"))?;
        if !(0.0..=1.0).contains(&self.probability)
            || self.probability <= 0.0
            || decimal_to_q32_trunc(self.probability)
                .map_err(|e| format!("{who}.probability: {e}"))?
                <= 0
        {
            return Err(format!(
                "{who}: buff_trigger.probability must quantize to (0, 1]"
            ));
        }
        validate_finite_f64("buff_trigger.delay", self.delay).map_err(|e| format!("{who}: {e}"))?;
        if self.delay < 0.0 {
            return Err(format!("{who}: buff_trigger.delay must be >= 0"));
        }
        decimal_to_q32_trunc(self.delay).map_err(|e| format!("{who}.delay: {e}"))?;
        validate_finite_f64("buff_trigger.interval", self.interval)
            .map_err(|e| format!("{who}: {e}"))?;
        if self.interval < 0.0 {
            return Err(format!("{who}: buff_trigger.interval must be >= 0"));
        }
        let interval_q32 =
            decimal_to_q32_trunc(self.interval).map_err(|e| format!("{who}.interval: {e}"))?;
        if let Some(range) = self.range {
            validate_finite_f64("buff_trigger.range", range).map_err(|e| format!("{who}: {e}"))?;
            if range <= 0.0
                || decimal_to_q32_trunc(range).map_err(|e| format!("{who}.range: {e}"))? <= 0
            {
                return Err(format!("{who}: buff_trigger.range must quantize to > 0"));
            }
        }
        self.validate_trigger_scope(who, interval_q32)?;
        if let Some(terrain) = &self.spawn_terrain {
            if self.trigger != BuffTriggerKind::OnHit {
                return Err(format!(
                    "{who}: buff_trigger spawn_terrain is only supported on trigger \"on_hit\""
                ));
            }
            terrain.validate(who)?;
        }
        self.buff.validate(who)
    }

    fn validate_trigger_scope(&self, who: &str, interval_q32: i64) -> Result<(), String> {
        match self.trigger {
            BuffTriggerKind::OnHit | BuffTriggerKind::OnBeHit => {
                if self.target != BuffTargetScope::Enemies {
                    return Err(format!(
                        "{who}: buff_trigger {:?} requires target \"enemies\"",
                        self.trigger
                    ));
                }
                if self.range.is_some()
                    || self.include_target_radius
                    || self.continuous
                    || self.delay > 0.0
                    || self.interval > 0.0
                {
                    return Err(format!(
                        "{who}: buff_trigger {:?} does not accept range, include_target_radius, delay, interval, or continuous",
                        self.trigger
                    ));
                }
                if self.trigger == BuffTriggerKind::OnHit && self.queued {
                    return Err(format!(
                        "{who}: buff_trigger on_hit does not support queued delivery"
                    ));
                }
            }
            BuffTriggerKind::OnBattleStart => {
                if self.continuous || self.interval > 0.0 || self.queued {
                    return Err(format!(
                        "{who}: buff_trigger on_battle_start does not accept continuous, interval, or queued"
                    ));
                }
                if self.target == BuffTargetScope::SelfUnit
                    && (self.range.is_some() || self.include_target_radius)
                {
                    return Err(format!(
                        "{who}: buff_trigger on_battle_start with target \"self\" does not accept range or include_target_radius"
                    ));
                }
                if self.target != BuffTargetScope::SelfUnit && self.range.is_none() {
                    return Err(format!(
                        "{who}: buff_trigger on_battle_start with non-self target requires range"
                    ));
                }
            }
            BuffTriggerKind::Periodic => {
                if self.queued || self.delay > 0.0 {
                    return Err(format!(
                        "{who}: buff_trigger periodic does not accept delay or queued delivery"
                    ));
                }
                if !self.continuous && (self.interval <= 0.0 || interval_q32 <= 0) {
                    return Err(format!(
                        "{who}: buff_trigger periodic requires continuous: true or interval quantizing to > 0"
                    ));
                }
                if self.target == BuffTargetScope::SelfUnit
                    && (self.range.is_some() || self.include_target_radius)
                {
                    return Err(format!(
                        "{who}: buff_trigger periodic with target \"self\" does not accept range or include_target_radius"
                    ));
                }
                if self.target != BuffTargetScope::SelfUnit && self.range.is_none() {
                    return Err(format!(
                        "{who}: buff_trigger periodic with non-self target requires range"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Declarative buff, slow, and control-beam immunity rules (`type: "buff_immunity"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "immunity categories are independent orthogonal flags"
)]
pub struct BuffImmunityEffect {
    /// Target cannot be converted by control beams; beams deal scaled direct damage.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_control_beam: bool,
    /// Ignores move-speed impairments written by active buffs.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_buff_slow: bool,
    /// Ignores tower-destruction loss buffs (`world.tower_levels[].loss_buff`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_tower_loss_buffs: bool,
    /// Ignores buffs that disable technologies (`disable_technology == true`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_emp_buffs: bool,
    /// Ignores buffs flagged as debuffs (`debuff == true`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_debuffs: bool,
    /// Additional explicit buff slugs ignored by this unit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_buff_slugs: Vec<String>,
}

impl BuffImmunityEffect {
    /// Validates that at least one immunity rule is specified and all slugs are valid.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        if !self.ignore_control_beam
            && !self.ignore_buff_slow
            && !self.ignore_tower_loss_buffs
            && !self.ignore_emp_buffs
            && !self.ignore_debuffs
            && self.ignore_buff_slugs.is_empty()
        {
            return Err(format!(
                "{who}: buff_immunity must specify at least one immunity flag or slug"
            ));
        }
        for slug in &self.ignore_buff_slugs {
            if !is_valid_skill_slug(slug) {
                return Err(format!(
                    "{who}: buff_immunity invalid ignore_buff_slugs entry {slug:?}"
                ));
            }
        }
        Ok(())
    }
}

/// Declarative stationary siege-stance effect (`type: "siege_mode"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiegeModeEffect {
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub max_life_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_interval_rate: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub attack_range_add: f64,
    /// Idle seconds with no enemy unit in range before exiting siege stance.
    pub duration: f64,
    /// Stationary unpack delay in seconds after exiting siege stance before moving.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub animation_delay: f64,
}

impl SiegeModeEffect {
    /// Validates finite Q32 bounds and positive duration.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        let life_q32 = decimal_to_q32_trunc(self.max_life_rate)
            .map_err(|e| format!("{who}.siege_mode.max_life_rate: {e}"))?;
        let interval_q32 = decimal_to_q32_trunc(self.attack_interval_rate)
            .map_err(|e| format!("{who}.siege_mode.attack_interval_rate: {e}"))?;
        let range_q32 = decimal_to_q32_trunc(self.attack_range_add)
            .map_err(|e| format!("{who}.siege_mode.attack_range_add: {e}"))?;
        let duration_q32 = decimal_to_q32_trunc(self.duration)
            .map_err(|e| format!("{who}.siege_mode.duration: {e}"))?;
        decimal_to_q32_trunc(self.animation_delay)
            .map_err(|e| format!("{who}.siege_mode.animation_delay: {e}"))?;
        if self.duration <= 0.0 || duration_q32 <= 0 {
            return Err(format!("{who}: siege_mode.duration must quantize to > 0"));
        }
        if self.animation_delay < 0.0 {
            return Err(format!("{who}: siege_mode.animation_delay must be >= 0"));
        }
        if crate::fixed::Q32_ONE.saturating_add(life_q32) <= 0 {
            return Err(format!(
                "{who}: siege_mode.max_life_rate reduces max life to zero or below"
            ));
        }
        if crate::fixed::Q32_ONE.saturating_add(interval_q32) <= 0 {
            return Err(format!(
                "{who}: siege_mode.attack_interval_rate reduces attack interval to zero or below"
            ));
        }
        if life_q32 == 0 && interval_q32 == 0 && range_q32 == 0 {
            return Err(format!(
                "{who}: siege_mode must specify at least one non-zero stat bonus"
            ));
        }
        Ok(())
    }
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
    SweepOverride(SweepOverrideEffect),
    DeploymentTrait {
        #[serde(rename = "trait")]
        trait_kind: DeploymentTraitKind,
    },
    Shield(ShieldEffect),
    DamageRule(DamageRuleEffect),
    SquadLink(SquadLinkEffect),
    InterceptMissile(InterceptMissileEffect),
    Behavior(BehaviorEffect),
    BuffTrigger(BuffTriggerEffect),
    BuffImmunity(BuffImmunityEffect),
    SiegeMode(SiegeModeEffect),
}

fn validate_scalar_or_by_level_f64(
    who: &str,
    field: &str,
    src: &ScalarOrByLevel<f64>,
) -> Result<(), String> {
    match src {
        ScalarOrByLevel::Scalar(v) => {
            decimal_to_q32_trunc(*v).map_err(|e| format!("{who}.{field}: {e}"))?;
        }
        ScalarOrByLevel::ByLevel(vs) => {
            if vs.is_empty() {
                return Err(format!("{who}.{field}: per-level array must not be empty"));
            }
            for v in vs {
                decimal_to_q32_trunc(*v).map_err(|e| format!("{who}.{field}: {e}"))?;
            }
        }
    }
    Ok(())
}

impl StatModifiersEffect {
    fn validate(&self, who: &str) -> Result<(), String> {
        for (field, value) in [
            ("max_life_rate", &self.max_life_rate),
            ("move_speed_add", &self.move_speed_add),
            ("exp_rate", &self.exp_rate),
            ("damage_rate", &self.damage_rate),
            ("attack_range_add", &self.attack_range_add),
            ("attack_range_rate", &self.attack_range_rate),
            ("attack_interval_add", &self.attack_interval_add),
            ("attack_interval_rate", &self.attack_interval_rate),
            ("splash_range_add", &self.splash_range_add),
            ("min_attack_range_add", &self.min_attack_range_add),
            ("projectile_speed_add", &self.projectile_speed_add),
            (
                "projectile_release_interval_add",
                &self.projectile_release_interval_add,
            ),
            (
                "projectile_scatter_radius_add",
                &self.projectile_scatter_radius_add,
            ),
            ("projectile_life_rate", &self.projectile_life_rate),
            ("flank_travel_time_rate", &self.flank_travel_time_rate),
            ("mine_damage_rate", &self.mine_damage_rate),
            ("shield_energy_rate", &self.shield_energy_rate),
            ("fire_range_add", &self.fire_range_add),
            ("fire_life_time_add", &self.fire_life_time_add),
        ] {
            if let Some(src) = value {
                validate_scalar_or_by_level_f64(who, field, src)?;
            }
        }
        if let Some(armor) = &self.armor_add {
            if !armor.is_non_empty() {
                return Err(format!("{who}: stat_modifiers armor_add must not be empty"));
            }
            match armor {
                ScalarOrByLevel::Scalar(v) if *v < 0 => {
                    return Err(format!("{who}: stat_modifiers armor_add must be >= 0"));
                }
                ScalarOrByLevel::ByLevel(vs) if vs.iter().any(|&v| v < 0) => {
                    return Err(format!(
                        "{who}: stat_modifiers armor_add entries must all be >= 0"
                    ));
                }
                _ => {}
            }
        }
        if let Some(ScalarOrByLevel::ByLevel(vs)) = &self.projectile_count_add
            && vs.is_empty()
        {
            return Err(format!(
                "{who}.projectile_count_add: per-level array must not be empty"
            ));
        }
        Ok(())
    }
}

impl TargetingRuleEffect {
    fn validate(&self, who: &str) -> Result<(), String> {
        if self.keep_air_attack && !self.toggle_air_attack {
            return Err(format!(
                "{who}: targeting_rule keep_air_attack requires toggle_air_attack: true"
            ));
        }
        if !self.toggle_air_attack
            && !self.inverse_lock_target
            && self.air_range_add.is_none()
            && self.ground_range_add.is_none()
            && self.air_score_offset.is_none()
            && self.ground_score_offset.is_none()
            && self.air_damage_rate.is_none()
            && self.ground_damage_rate.is_none()
            && self.priority.is_none()
        {
            return Err(format!(
                "{who}: targeting_rule must specify at least one targeting modification"
            ));
        }
        for (field, value) in [
            ("air_range_add", self.air_range_add),
            ("ground_range_add", self.ground_range_add),
            ("air_score_offset", self.air_score_offset),
            ("ground_score_offset", self.ground_score_offset),
            ("air_damage_rate", self.air_damage_rate),
            ("ground_damage_rate", self.ground_damage_rate),
        ] {
            if let Some(v) = value {
                decimal_to_q32_trunc(v).map_err(|e| format!("{who}.{field}: {e}"))?;
            }
        }
        Ok(())
    }
}

impl SweepOverrideEffect {
    fn validate(&self, who: &str) -> Result<(), String> {
        if self.perpendicular.is_none()
            && !self.reverse
            && !self.disable_direction_change
            && self.length_add == 0.0
            && self.width_add == 0.0
        {
            return Err(format!(
                "{who}: sweep_override must specify at least one sweep modification"
            ));
        }
        decimal_to_q32_trunc(self.length_add).map_err(|e| format!("{who}.length_add: {e}"))?;
        decimal_to_q32_trunc(self.width_add).map_err(|e| format!("{who}.width_add: {e}"))?;
        Ok(())
    }
}

impl Effect {
    /// Validates finite numeric ranges and structural invariants of an effect
    /// without external behavior templates (inline behaviors validate standalone).
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate(&self, who: &str) -> Result<(), String> {
        let empty = BTreeMap::new();
        self.validate_with_templates(who, &empty)
    }

    /// Validates finite numeric ranges, structural invariants, and any
    /// compile-time behavior template references against `templates`.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first violated invariant.
    pub fn validate_with_templates(
        &self,
        who: &str,
        templates: &BTreeMap<String, BehaviorTemplateSpec>,
    ) -> Result<(), String> {
        match self {
            Self::StatModifiers(stats) => stats.validate(who),
            Self::TargetingRule(rule) => rule.validate(who),
            Self::SweepOverride(sweep) => sweep.validate(who),
            Self::DeploymentTrait { .. } => Ok(()),
            Self::Shield(shield) => shield.validate(who),
            Self::DamageRule(rule) => rule.validate(who),
            Self::SquadLink(link) => link.validate(who),
            Self::InterceptMissile(intercept) => intercept.validate(who),
            Self::Behavior(behavior) => behavior.compile(who, templates).map(|_| ()),
            Self::BuffTrigger(trigger) => trigger.validate(who),
            Self::BuffImmunity(immunity) => immunity.validate(who),
            Self::SiegeMode(siege) => siege.validate(who),
        }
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
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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
    #[serde(default, skip_serializing_if = "is_false")]
    pub deferred: bool,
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

/// Maximum number of sub-effects allowed for a single battlefield power.
pub const MAX_POWER_SUB_EFFECT_COUNT: u32 = 1024;

impl BattleSkillDeploymentSpec {
    fn validate(&self, who: &str) -> Result<(), String> {
        if self.positions == 0 {
            return Err(format!("{who}: deployment.positions must be > 0"));
        }
        match self.shape {
            BattleSkillShapeSpec::Circle { radius } => {
                if radius <= 0 {
                    return Err(format!("{who}: deployment circle radius must be > 0"));
                }
            }
            BattleSkillShapeSpec::RandomCircle {
                outer_radius,
                radius,
            } => {
                if radius <= 0 || outer_radius <= radius {
                    return Err(format!(
                        "{who}: deployment random_circle requires 0 < radius < outer_radius"
                    ));
                }
            }
            BattleSkillShapeSpec::Line { width, length } => {
                if width <= 0 || length <= 0 {
                    return Err(format!(
                        "{who}: deployment line width and length must be > 0"
                    ));
                }
            }
            BattleSkillShapeSpec::Path { width, max_segment } => {
                if width <= 0 || max_segment <= 0 {
                    return Err(format!(
                        "{who}: deployment path width and max_segment must be > 0"
                    ));
                }
            }
        }
        if let Some(radius) = self.tower_exclusion_radius
            && radius < 0
        {
            return Err(format!(
                "{who}: deployment.tower_exclusion_radius must be >= 0"
            ));
        }
        Ok(())
    }
}

fn validate_power_clock(who: &str, field: &str, v: f64) -> Result<(), String> {
    validate_finite_f64(field, v).map_err(|e| format!("{who}: {e}"))?;
    if v < 0.0 {
        return Err(format!("{who}: {field} must be >= 0"));
    }
    decimal_to_q32_trunc(v).map_err(|e| format!("{who}.{field}: {e}"))?;
    Ok(())
}

impl PowerEffectSpec {
    fn validate(&self, units: &BTreeMap<String, UnitSpec>, who: &str) -> Result<(), String> {
        match self {
            Self::Damage {
                damage,
                count,
                start_time,
                move_speed,
                move_time,
                interval,
                buff,
                ..
            } => {
                if *damage <= 0 || i32::try_from(*damage).is_err() {
                    return Err(format!("{who}: damage must be in 1..=i32::MAX"));
                }
                if *count == 0 || *count > MAX_POWER_SUB_EFFECT_COUNT {
                    return Err(format!(
                        "{who}: count must be in 1..={MAX_POWER_SUB_EFFECT_COUNT}"
                    ));
                }
                validate_power_clock(who, "start_time", *start_time)?;
                validate_power_clock(who, "move_speed", *move_speed)?;
                validate_power_clock(who, "move_time", *move_time)?;
                validate_power_clock(who, "interval", *interval)?;
                if let Some(b) = buff {
                    b.validate(who)?;
                }
            }
            Self::Buff {
                shield_damage,
                start_time,
                move_speed,
                move_time,
                buff,
            } => {
                if *shield_damage < 0 || i32::try_from(*shield_damage).is_err() {
                    return Err(format!("{who}: shield_damage must be in 0..=i32::MAX"));
                }
                validate_power_clock(who, "start_time", *start_time)?;
                validate_power_clock(who, "move_speed", *move_speed)?;
                validate_power_clock(who, "move_time", *move_time)?;
                buff.validate(who)?;
            }
            Self::Shield {
                energy,
                start_time,
                move_speed,
                move_time,
            } => {
                if *energy <= 0 || i32::try_from(*energy).is_err() {
                    return Err(format!("{who}: shield energy must be in 1..=i32::MAX"));
                }
                validate_power_clock(who, "start_time", *start_time)?;
                validate_power_clock(who, "move_speed", *move_speed)?;
                validate_power_clock(who, "move_time", *move_time)?;
            }
            Self::Terrain {
                kind,
                count,
                rounds,
                start_time,
                move_speed,
                move_time,
                interval,
                life_time,
                fire_life_time,
                buff,
            } => {
                if *count == 0 || *count > MAX_POWER_SUB_EFFECT_COUNT {
                    return Err(format!(
                        "{who}: terrain count must be in 1..={MAX_POWER_SUB_EFFECT_COUNT}"
                    ));
                }
                if *rounds == 0 {
                    return Err(format!("{who}: terrain rounds must be >= 1"));
                }
                validate_power_clock(who, "start_time", *start_time)?;
                validate_power_clock(who, "move_speed", *move_speed)?;
                validate_power_clock(who, "move_time", *move_time)?;
                validate_power_clock(who, "interval", *interval)?;
                validate_power_clock(who, "life_time", *life_time)?;
                validate_power_clock(who, "fire_life_time", *fire_life_time)?;
                if *kind == TerrainKind::Oil && decimal_to_q32_trunc(*fire_life_time)? == 0 {
                    return Err(format!("{who}: oil fire_life_time must quantize to > 0"));
                }
                if let Some(b) = buff {
                    b.validate(who)?;
                }
            }
            Self::Support { unit, .. } if !units.contains_key(unit) => {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_effect(json: &str) -> Effect {
        serde_json::from_str(json).expect("valid effect JSON")
    }

    #[test]
    fn effect_primitives_roundtrip_and_validate() {
        let cases = [
            r#"{"type":"stat_modifiers","min_attack_range_add":75,"projectile_speed_add":-200,"projectile_count_add":3,"projectile_release_interval_add":0.5,"projectile_scatter_radius_add":29}"#,
            r#"{"type":"targeting_rule","skill_scope":"main","toggle_air_attack":true,"keep_air_attack":true}"#,
            r#"{"type":"targeting_rule","air_range_add":30,"air_score_offset":-30,"air_damage_rate":0.9,"inverse_lock_target":true,"priority":"highest_life"}"#,
            r#"{"type":"sweep_override","perpendicular":false,"reverse":true,"disable_direction_change":true,"length_add":10,"width_add":2}"#,
            r#"{"type":"deployment_trait","trait":"rvo_team_group"}"#,
            r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1,"weapon_count":4}"#,
            r#"{"type":"intercept_missile","attack":21067,"range_min":25,"range_max":150,"prepare_time":0.2,"interval":0.4,"cooling_time":0,"rise_interval":0.1,"decline":0.08,"lower_limit":0.4,"rise":0.001,"probability":1,"preemptive":true}"#,
            r#"{"type":"stat_modifiers","mine_damage_rate":2}"#,
            r#"{"type":"behavior","initial":"spread","states":{"spread":{"overlays":[{"type":"rvo_team_radius","radius":3.4}]},"engaged":{}},"transitions":[{"from":"spread","on":"on_post_move","guard":{"kind":"lock_target_edge_distance","op":"le","value":25},"to":"engaged"}]}"#,
        ];
        for raw in cases {
            let effect: Effect = serde_json::from_str(raw).expect("valid effect JSON");
            effect.validate("test").expect("effect validates");
            let encoded = serde_json::to_string(&effect).expect("serialize effect");
            let decoded: Effect = serde_json::from_str(&encoded).expect("roundtrip effect");
            assert_eq!(decoded, effect);
        }
    }

    #[test]
    fn effect_validation_rejects_empty_and_out_of_bounds_configs() {
        let invalid_effects = [
            Effect::TargetingRule(TargetingRuleEffect::default()),
            Effect::TargetingRule(TargetingRuleEffect {
                keep_air_attack: true,
                ..TargetingRuleEffect::default()
            }),
            Effect::SweepOverride(SweepOverrideEffect::default()),
            Effect::StatModifiers(StatModifiersEffect {
                projectile_count_add: Some(ScalarOrByLevel::ByLevel(Vec::new())),
                ..StatModifiersEffect::default()
            }),
            Effect::StatModifiers(StatModifiersEffect {
                projectile_speed_add: Some(ScalarOrByLevel::Scalar(f64::NAN)),
                ..StatModifiersEffect::default()
            }),
        ];
        for effect in invalid_effects {
            assert!(
                effect.validate("invalid").is_err(),
                "expected invalid effect to fail closed: {effect:?}"
            );
        }
    }

    #[test]
    fn stat_modifiers_armor_add_validates_scalar_and_by_level_fail_closed() {
        let scalar = parse_effect(r#"{"type":"stat_modifiers","armor_add":60}"#);
        assert!(scalar.validate("test").is_ok());

        let by_level =
            parse_effect(r#"{"type":"stat_modifiers","armor_add":[60,120,180,240,300]}"#);
        assert!(by_level.validate("test").is_ok());

        let negative = parse_effect(r#"{"type":"stat_modifiers","armor_add":-10}"#);
        assert!(negative.validate("test").is_err());

        let empty = parse_effect(r#"{"type":"stat_modifiers","armor_add":[]}"#);
        assert!(empty.validate("test").is_err());

        let negative_entry = parse_effect(r#"{"type":"stat_modifiers","armor_add":[60,-1,180]}"#);
        assert!(negative_entry.validate("test").is_err());
    }

    #[test]
    fn damage_rule_validates_all_actions_and_rejects_invalid_bounds() {
        let valid_cases = [
            r#"{"type":"damage_rule","trigger":"on_damage_dealt","guard":{"exclusivity_group":"life_leech","priority":100},"action":{"kind":"heal_attacker","ratio":0.9}}"#,
            r#"{"type":"damage_rule","trigger":"on_pre_damage","guard":{"target_kind":"unit"},"action":{"kind":"execute","threshold":[320,520,720],"ignores_shield":true}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","skill_scope":"all_skills","guard":{"target_kind":"unit"},"action":{"kind":"percent_remaining_life","rate":0.5}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"secondary_splash","damage":75,"splash_radius":30,"hits_main_target":false,"affected_by_buff":true}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":1,"damage_rate_per_hop":0.35}}"#,
        ];
        for json in valid_cases {
            let effect = parse_effect(json);
            assert!(effect.validate("test").is_ok(), "should accept {json}");
        }

        let invalid_cases = [
            // Incompatible trigger/action combinations.
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"heal_attacker","ratio":0.8}}"#,
            r#"{"type":"damage_rule","trigger":"on_damage_dealt","action":{"kind":"execute","threshold":320}}"#,
            r#"{"type":"damage_rule","trigger":"on_pre_damage","action":{"kind":"percent_remaining_life","rate":0.5}}"#,
            r#"{"type":"damage_rule","trigger":"on_damage_dealt","action":{"kind":"secondary_splash","damage":75,"splash_radius":30}}"#,
            r#"{"type":"damage_rule","trigger":"on_pre_damage","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":1,"damage_rate_per_hop":0.35}}"#,
            // Invalid exclusivity group slug.
            r#"{"type":"damage_rule","trigger":"on_damage_dealt","guard":{"exclusivity_group":"Bad Group!"},"action":{"kind":"heal_attacker","ratio":0.8}}"#,
            // Non-positive or sub-quantum bounds.
            r#"{"type":"damage_rule","trigger":"on_damage_dealt","action":{"kind":"heal_attacker","ratio":0.0}}"#,
            r#"{"type":"damage_rule","trigger":"on_damage_dealt","action":{"kind":"heal_attacker","ratio":1e-12}}"#,
            r#"{"type":"damage_rule","trigger":"on_pre_damage","action":{"kind":"execute","threshold":0}}"#,
            r#"{"type":"damage_rule","trigger":"on_pre_damage","action":{"kind":"execute","threshold":[]}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"percent_remaining_life","rate":1.5}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"percent_remaining_life","rate":1e-12}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"secondary_splash","damage":-1,"splash_radius":30}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"secondary_splash","damage":75,"splash_radius":0.0}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":25,"preferred_range":30,"delay":0.2,"max_hops":1,"damage_rate_per_hop":0.35}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.0,"max_hops":1,"damage_rate_per_hop":0.35}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":0,"damage_rate_per_hop":0.35}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":65,"damage_rate_per_hop":0.35}}"#,
            r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":1,"damage_rate_per_hop":0.0}}"#,
        ];
        for json in invalid_cases {
            let effect = parse_effect(json);
            assert!(effect.validate("test").is_err(), "should reject {json}");
        }
    }

    #[test]
    fn squad_link_validates_modes_and_rejects_invalid_bounds() {
        let share = parse_effect(
            r#"{"type":"squad_link","link_distance":25,"mode":{"kind":"share_damage"}}"#,
        );
        assert!(share.validate("test").is_ok());

        let scale = parse_effect(
            r#"{"type":"squad_link","link_distance":35,"max_group_size":2,"mode":{"kind":"scale_damage","damage_rate_per_link":0.8}}"#,
        );
        assert!(scale.validate("test").is_ok());

        let invalid_cases = [
            r#"{"type":"squad_link","link_distance":0,"mode":{"kind":"share_damage"}}"#,
            r#"{"type":"squad_link","link_distance":1e-12,"mode":{"kind":"share_damage"}}"#,
            r#"{"type":"squad_link","link_distance":25,"max_group_size":1,"mode":{"kind":"share_damage"}}"#,
            r#"{"type":"squad_link","link_distance":35,"max_group_size":2,"mode":{"kind":"scale_damage","damage_rate_per_link":0.0}}"#,
            r#"{"type":"squad_link","link_distance":35,"max_group_size":2,"mode":{"kind":"scale_damage","damage_rate_per_link":1e-12}}"#,
        ];
        for json in invalid_cases {
            let effect = parse_effect(json);
            assert!(effect.validate("test").is_err(), "should reject {json}");
        }
    }

    #[test]
    fn intercept_missile_validates_bounds_and_rejects_invalid_configs() {
        let valid = parse_effect(
            r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
        );
        assert!(valid.validate("test").is_ok());

        let invalid_cases = [
            // Non-positive attack.
            r#"{"type":"intercept_missile","attack":0,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
            // Inverted range.
            r#"{"type":"intercept_missile","attack":55000,"range_min":150,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
            // Interval shorter than prepare_time.
            r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.2,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
            // Zero rise_interval.
            r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
            // Out-of-range lower_limit / probability.
            r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0,"rise":0.001,"probability":1}"#,
            r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1.5}"#,
            // Zero weapon_count.
            r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1,"weapon_count":0}"#,
        ];
        for json in invalid_cases {
            let effect = parse_effect(json);
            assert!(effect.validate("test").is_err(), "should reject {json}");
        }
    }

    #[test]
    fn shield_and_shield_energy_rate_effects_validate_fail_closed() {
        let valid = [
            r#"{"type":"stat_modifiers","shield_energy_rate":0.4}"#,
            r#"{"type":"shield","kind":"personal","life_rate":1.0,"priority":1}"#,
            r#"{"type":"shield","kind":"personal","life_rate":1.0}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":65,"energy":60000,"priority":1}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":65,"energy":80000,"recover_time":20,"priority":1}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":[40000,80000,120000]}"#,
        ];
        for json in valid {
            let effect = parse_effect(json);
            effect
                .validate("test")
                .unwrap_or_else(|e| panic!("should accept {json}: {e}"));
        }

        let invalid = [
            r#"{"type":"stat_modifiers","shield_energy_rate":[]}"#,
            r#"{"type":"shield","kind":"personal","life_rate":0.0}"#,
            r#"{"type":"shield","kind":"personal","life_rate":-0.5}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":0,"energy":60000}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":0}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":[]}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":[40000,-1]}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":60000,"recover_time":0}"#,
            r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":60000,"recover_time":-5}"#,
        ];
        for json in invalid {
            let effect = parse_effect(json);
            assert!(effect.validate("test").is_err(), "should reject {json}");
        }
    }

    #[test]
    fn buff_trigger_immunity_and_siege_mode_validate_fail_closed() {
        let valid = [
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":0.5,"buff":{"slug":"emp_slow","duration":4,"debuff":true,"disable_technology":true,"move_speed_rate":-0.4}}"#,
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","buff":{"slug":"acid_hit","duration":1,"debuff":true,"amplify_damage_rate":2.5},"spawn_terrain":{"kind":"acid","radius":15,"life_time":20,"buff":{"slug":"acid_hit","duration":1,"debuff":true,"amplify_damage_rate":2.5}}}"#,
            r#"{"type":"buff_trigger","trigger":"on_be_hit","target":"enemies","queued":true,"buff":{"slug":"emp_retaliate","duration":3,"debuff":true,"disable_technology":true}}"#,
            r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"distance_boost","duration":9999,"step_time":0.5,"attack_range_value":1,"stacking":{"condition":"distance_moved","condition_param":7,"max_stacks":100}}}"#,
            r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"other_allies","range":100,"include_target_radius":true,"delay":0.6,"buff":{"slug":"photon_aura","duration":20,"invincible":true,"amplify_damage_rate":-0.3}}"#,
            r#"{"type":"buff_trigger","trigger":"periodic","target":"allies_and_self","range":100,"include_target_radius":true,"interval":2,"continuous":true,"buff":{"slug":"radar_aura","duration":2,"attack_range_value":10}}"#,
            r#"{"type":"buff_immunity","ignore_control_beam":true,"ignore_emp_buffs":true,"ignore_tower_loss_buffs":true,"ignore_buff_slugs":["emp_slow"]}"#,
            r#"{"type":"siege_mode","max_life_rate":0.5,"attack_interval_rate":-0.2,"attack_range_add":30,"duration":7,"animation_delay":0.3}"#,
        ];
        for json in valid {
            let effect = parse_effect(json);
            effect
                .validate("test")
                .unwrap_or_else(|e| panic!("should accept {json}: {e}"));
            let encoded = serde_json::to_string(&effect).expect("serialize");
            let decoded: Effect = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, effect);
        }

        let invalid = [
            // Sub-quantum or out-of-range probability.
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":0.0,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":1e-12,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":1.1,"buff":{"slug":"a","duration":1}}"#,
            // Trigger/target/option mismatches.
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"self","buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","queued":true,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","range":10,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","include_target_radius":true,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","range":10,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"other_allies","buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"periodic","target":"self","buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"periodic","target":"self","interval":1e-12,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"periodic","target":"self","interval":1,"delay":0.5,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"periodic","target":"enemies","continuous":true,"buff":{"slug":"a","duration":1}}"#,
            r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"a","duration":1},"spawn_terrain":{"kind":"acid","radius":10,"life_time":5,"buff":{"slug":"a","duration":1}}}"#,
            // Invalid stacking config.
            r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"a","duration":10,"stacking":{"condition":"distance_moved","max_stacks":10}}}"#,
            r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"a","duration":10,"stacking":{"condition":"distance_moved","condition_param":0,"max_stacks":10}}}"#,
            r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"a","duration":10,"stacking":{"condition":"periodic_step","max_stacks":0}}}"#,
            // Empty or invalid buff_immunity.
            r#"{"type":"buff_immunity"}"#,
            r#"{"type":"buff_immunity","ignore_buff_slugs":["Bad Slug!"]}"#,
            // Out-of-bounds siege_mode.
            r#"{"type":"siege_mode","duration":7}"#,
            r#"{"type":"siege_mode","max_life_rate":0.5,"duration":0}"#,
            r#"{"type":"siege_mode","max_life_rate":0.5,"duration":1e-12}"#,
            r#"{"type":"siege_mode","max_life_rate":-1.0,"duration":7}"#,
            r#"{"type":"siege_mode","attack_interval_rate":-1.0,"duration":7}"#,
            r#"{"type":"siege_mode","max_life_rate":0.5,"duration":7,"animation_delay":-0.1}"#,
        ];
        for json in invalid {
            let effect = parse_effect(json);
            assert!(effect.validate("test").is_err(), "should reject {json}");
        }
    }

    #[test]
    fn pack_rules_buff_slug_collectors_cover_triggers_terrains_and_immunities() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let pack = crate::ModPack::load(dir).expect("load reference pack");
        let mut rules = (*pack.rules).clone();
        rules.equipments.insert(
            "test_eq".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![
                    parse_effect(
                        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","buff":{"slug":"emp_hit","duration":4,"debuff":true,"disable_technology":true},"spawn_terrain":{"kind":"acid","radius":10,"life_time":15,"buff":{"slug":"acid_pool","duration":1,"debuff":true}}}"#,
                    ),
                    parse_effect(
                        r#"{"type":"buff_immunity","ignore_buff_slugs":["ignored_extra"]}"#,
                    ),
                ],
            },
        );
        let all = rules.collect_all_buff_slugs();
        assert!(all.contains("emp_hit"));
        assert!(all.contains("acid_pool"));
        assert!(all.contains("ignored_extra"));
        let emp = rules.collect_emp_buff_slugs();
        assert!(emp.contains("emp_hit"));
        assert!(!emp.contains("acid_pool"));
    }

    #[test]
    fn terrain_power_validates_counts_clocks_and_ignition() {
        let validate = |json| {
            let effect: PowerEffectSpec = serde_json::from_value(json).unwrap();
            effect.validate(&BTreeMap::new(), "zone")
        };
        let valid = serde_json::json!({
            "category":"terrain", "kind":"oil", "count":MAX_POWER_SUB_EFFECT_COUNT,
            "start_time":0, "fire_life_time":1, "rounds":2
        });
        validate(valid.clone()).unwrap();
        for (field, value) in [
            ("count", 0),
            ("count", MAX_POWER_SUB_EFFECT_COUNT + 1),
            ("rounds", 0),
            ("fire_life_time", 0),
        ] {
            let mut bad = valid.clone();
            bad[field] = value.into();
            assert!(validate(bad).unwrap_err().contains(field));
        }
        for field in [
            "start_time",
            "move_speed",
            "move_time",
            "interval",
            "life_time",
            "fire_life_time",
        ] {
            for value in [-0.01, 1e20] {
                let mut bad = valid.clone();
                bad[field] = value.into();
                assert!(validate(bad).unwrap_err().contains(field));
            }
        }
        let mut bad = valid;
        bad["buff"] = serde_json::json!({"slug":"slow","duration":-1});
        assert!(validate(bad).is_err());
    }

    #[test]
    fn power_spec_validation_enforces_bounds_fail_closed() {
        let parse_power = |json: &str| -> PowerSpec {
            serde_json::from_str(json).unwrap_or_else(|e| panic!("failed to parse {json}: {e}"))
        };
        let validate_power = |spec: &PowerSpec| -> std::result::Result<(), String> {
            if let Some(dep) = &spec.deployment {
                dep.validate("test_power")?;
            }
            spec.effect.validate(&BTreeMap::new(), "test_power")
        };
        let valid = [
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":1000,"count":1,"start_time":2,"move_speed":200,"move_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":25,"length":100},"map_rule":"overlap"},"effect":{"category":"damage","damage":500,"count":3,"start_time":1,"interval":0.5,"crosses_shields":true,"direct_hit":true}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"random_circle","outer_radius":60,"radius":20},"map_rule":"overlap"},"effect":{"category":"damage","damage":400,"count":5,"start_time":1,"interval":0.2}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":40},"map_rule":"overlap"},"effect":{"category":"buff","shield_damage":5000,"start_time":1.5,"buff":{"slug":"emp_zone","duration":5,"debuff":true,"disable_technology":true}}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":70},"map_rule":"overlap"},"effect":{"category":"shield","energy":40000,"start_time":1,"move_speed":300,"move_time":1}}"#,
        ];
        for json in valid {
            let spec = parse_power(json);
            validate_power(&spec).unwrap_or_else(|e| panic!("should accept {json}: {e}"));
        }

        let invalid = [
            // Non-positive or excessive damage / count / energy.
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":0,"count":1,"start_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":0,"start_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1025,"start_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":70},"map_rule":"overlap"},"effect":{"category":"shield","energy":0,"start_time":1}}"#,
            // Negative timing or shield_damage.
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":-0.5}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1,"move_speed":-1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1,"interval":-0.1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"buff","shield_damage":-1,"start_time":1,"buff":{"slug":"emp_zone","duration":5,"debuff":true}}}"#,
            // Invalid deployment shape dimensions & position counts.
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":0,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":0},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"random_circle","outer_radius":20,"radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"random_circle","outer_radius":30,"radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":0,"length":100},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":20,"length":0},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
        ];
        for json in invalid {
            let spec = parse_power(json);
            assert!(
                validate_power(&spec).is_err(),
                "should reject invalid power {json}"
            );
        }
    }
}
