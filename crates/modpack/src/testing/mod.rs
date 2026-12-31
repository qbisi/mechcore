//! In-memory zero-pack test builders shared across workspace crates via the
//! `test-support` feature (dev-dependencies only; never compiled into release
//! binaries).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Decode test rule fragments through the same value tree as `PackRules::from_json`.
/// Direct tagged-enum decoding can buffer decimals as private maps when a
/// workspace dependency enables `serde_json/arbitrary_precision`.
///
/// # Errors
/// Returns a JSON error for malformed input or an invalid rule structure.
pub fn decode_rule<T: serde::de::DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    serde_json::from_value(serde_json::from_str(text)?)
}

mod sandbox;
pub use sandbox::{sandbox_builder, sandbox_pack, write_sandbox_dir};

use crate::behaviors::{
    BehaviorParamValue, BehaviorTemplate, BehaviorTemplateRef, MovementActionSpec,
    MovementArrivalSpec, MovementCombatSpec, MovementExposedActionSpec, MovementExposedOp,
    MovementMachineSpec, MovementOverlaySpec, MovementStatePhase, MovementStateSpec,
    MovementTransitionMode, MovementTransitionSpec, MovementTrigger, ParamSlot, TransitionFrom,
};
use crate::pack::{BUILTIN_CAPABILITY, ModPack, PACK_SCHEMA_VERSION, PackKind, PackManifest};
use crate::pack_rules::{
    AttackTargets, AttackTiming, CoreScoreRatesSpec, EconomyModeSpec, EquipmentSpec,
    ExperienceSpec, Footprint, FormationConfig, FormationFootprint, GroundFireSpec, MapRegionSpec,
    MapRegionType, MapSlotSpec, MapSpec, MapStructureSpec, ModeRulesSpec, OpeningModeSpec,
    OpeningStructureSpec, PACK_RULES_SCHEMA_VERSION, PackRules, PerkSpec, ReinforcementModeSpec,
    RvoConfig, RvoSize, ScalarOrByLevel, ScenarioDefaultsSpec, ScenarioSpec, SlotFacing,
    StarterSpec, StructureSpec, SuperDeploymentSpec, TacticSpec, TechSpec, TowerDestroyedBuffSpec,
    TowerLevelSpec, UnitCardSpec, UnitDomain, UnitExperienceSpec, UnitLocomotionSpec, UnitPoolSpec,
    UnitPriceSpec, UnitSpec, VariantSpec, WorldSpec,
};
use crate::skills::{
    DamageAmount, DamageEffect, ImpactOrigin, RangeSource, SkillDelivery, SkillEffectEntry,
    SkillSlotSpec, SkillSpec, SlotScheduling, SlotTopology, SlotUnlock, WeaponLayout,
    WindupInterrupt,
};
use crate::types::{Position, RoundSupply, UnitSize};

/// Canonical 5-state `burrow` movement behavior template JSON used by
/// [`TestPackBuilder::with_burrow_template`].
pub const BURROW_TEMPLATE_JSON: &str = r#"{
  "kind": "movement",
  "params": {
    "enter": "seconds",
    "exit": "seconds",
    "exit_keep": "seconds",
    "attack_range": "meters"
  },
  "initial": "surface",
  "states": {
    "surface": {},
    "burrowing": {
      "phase": "transitioning",
      "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
      "on_enter": [
        {"kind": "start_timer", "duration": {"param": "enter"}},
        {"kind": "emit_event", "event": "burrow_start"}
      ]
    },
    "underground": {
      "phase": "active",
      "export_states": ["underground"],
      "overlays": [
        {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
        {"type": "visibility", "visibility": "hide"},
        {"type": "suppress_main_attack"}
      ]
    },
    "emerging_hidden": {
      "phase": "transitioning",
      "overlays": [
        {"type": "lock_agent"},
        {"type": "suspend_skills"},
        {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
        {"type": "visibility", "visibility": "hide"}
      ],
      "on_enter": [
        {"kind": "start_timer", "duration": {"param": "exit"}, "milestone": {"param": "exit_keep"}},
        {"kind": "emit_event", "event": "emerge_start"}
      ]
    },
    "emerging_visible": {
      "phase": "transitioning",
      "overlays": [
        {"type": "lock_agent"},
        {"type": "suspend_skills"},
        {"type": "rvo_channel", "channel": {"kind": "subterranean"}}
      ]
    }
  },
  "transitions": [
    {"from": "surface", "on": "enter_moving", "to": "burrowing"},
    {"from": "burrowing", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "burrow_finish"}], "to": "underground"},
    {"from": "underground", "on": "leave_moving", "to": "emerging_hidden"},
    {"from": "emerging_hidden", "on": "timer_milestone", "to": "emerging_visible"},
    {"from": ["emerging_hidden", "emerging_visible"], "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
    {"from": ["emerging_hidden", "emerging_visible"], "on": "death", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
    {"from": "burrowing", "on": "death", "to": "surface"},
    {"from": "underground", "on": "fight_exit", "actions": [{"kind": "keep_agent_locked"}], "to": "surface"},
    {"from": "surface", "on": "idle_to_attack", "mode": "pass_through", "to": "surface"}
  ],
  "exposed_actions": {
    "scale_transition_time": {"op": "scale_active_timer", "allowed_on_event": "emerge_start"}
  },
  "arrival": {"exit_range": {"param": "attack_range"}, "check_lock_under_waypoint": true},
  "combat": {
    "idle_touch_radius_multiplier": 10,
    "reaches_hidden_non_stealth": true,
    "waypoint_immediate_research": true,
    "defer_fight_end_drain": true
  }
}"#;

/// Parse a minimal in-memory test template using the directory pack syntax.
///
/// # Panics
/// Panics on a malformed test definition.
#[must_use]
pub fn parse_fsm(source: &str) -> BehaviorTemplate {
    let value = crate::behaviors::dsl::parse(source).expect("test FSM source");
    serde_json::from_value(value).expect("test FSM template")
}

/// Fluent in-memory builder for minimal valid `ModPack` v2 instances.
///
/// Ships with three neutral default units (`melee`, `ranged`, `air`), standard
/// two-player territories/towers (`energy_tower`, `research_center`,
/// `defensive_wall`), map `arena_default`, and mode `standard_1v1`.
#[derive(Debug, Clone)]
pub struct TestPackBuilder {
    pub(super) manifest: PackManifest,
    pub(super) rules: PackRules,
    sources: BTreeMap<String, String>,
}

impl TestPackBuilder {
    /// Creates a minimal valid in-memory `ModPack` with zero filesystem I/O.
    #[must_use]
    pub fn minimal() -> Self {
        let mut units = BTreeMap::new();
        units.insert("melee".to_owned(), TestUnitBuilder::melee().build());
        units.insert("ranged".to_owned(), TestUnitBuilder::ranged().build());
        units.insert("air".to_owned(), TestUnitBuilder::air().build());

        let mut structures = BTreeMap::new();
        structures.insert("energy_tower".to_owned(), default_tower());
        structures.insert("research_center".to_owned(), default_tower());
        structures.insert("defensive_wall".to_owned(), default_wall());

        let mut maps = BTreeMap::new();
        maps.insert("arena_default".to_owned(), default_standard_1v1_map());

        let mut modes = BTreeMap::new();
        modes.insert("standard_1v1".to_owned(), default_mode());

        let mut perks = BTreeMap::new();
        perks.insert(
            "tactical_officer".to_owned(),
            PerkSpec {
                core_hp_delta: None,
                supply: Some(100),
                economy: None,
                grants: Vec::new(),
                filter: None,
                deferred: false,
                effects: Vec::new(),
            },
        );

        let manifest = PackManifest {
            schema_version: PACK_SCHEMA_VERSION,
            kind: PackKind::Pack,
            id: "test_minimal".to_owned(),
            version: "1.0.0".to_owned(),
            name: BTreeMap::new(),
            description: None,
            compat_build: Some("1.0.0".to_owned()),
            extends: None,
            rules_dir: None,
            rules_file: None,
            compat_dir: None,
            assets_manifest: None,
            capabilities: vec![BUILTIN_CAPABILITY.to_owned()],
        };

        let rules = PackRules {
            schema_version: PACK_RULES_SCHEMA_VERSION,
            build: None,
            world: default_world(),
            units,
            structures,
            contraptions: BTreeMap::new(),
            equipments: BTreeMap::new(),
            perks,
            tactics: BTreeMap::new(),
            behaviors: BTreeMap::new(),
            maps,
            modes,
        };

        Self {
            manifest,
            rules,
            sources: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.manifest.id = id.into();
        self
    }

    #[must_use]
    pub fn with_unit(mut self, slug: impl Into<String>, unit: UnitSpec) -> Self {
        self.rules.units.insert(slug.into(), unit);
        self
    }

    /// Mutates an existing unit in place (panics if `slug` is missing).
    #[must_use]
    pub fn with_unit_mut(mut self, slug: &str, f: impl FnOnce(&mut UnitSpec)) -> Self {
        let unit = self
            .rules
            .units
            .get_mut(slug)
            .unwrap_or_else(|| panic!("test pack missing unit {slug:?}"));
        f(unit);
        self
    }

    #[must_use]
    pub fn with_behavior(mut self, slug: impl Into<String>, template: BehaviorTemplate) -> Self {
        self.rules.behaviors.insert(slug.into(), template);
        self
    }

    /// Add a source template suitable for both in-memory and directory tests.
    #[must_use]
    pub fn with_fsm(mut self, name: &str, source: &str) -> Self {
        let tpl = parse_fsm(source);
        self.sources.insert(name.to_owned(), source.to_owned());
        self.rules.behaviors.insert(name.to_owned(), tpl);
        self
    }

    /// Parses and inserts a behavior template JSON (`skill` or `movement`).
    #[must_use]
    pub fn with_behavior_json(self, slug: impl Into<String>, raw_json: &str) -> Self {
        let template: BehaviorTemplate =
            decode_rule(raw_json).unwrap_or_else(|e| panic!("invalid test behavior JSON: {e}"));
        self.with_behavior(slug, template)
    }

    /// Registers the canonical 5-state `burrow` movement template.
    #[must_use]
    pub fn with_burrow_template(self) -> Self {
        self.with_fsm("burrow",r"movement
param enter: seconds
param exit: seconds
param exit_keep: seconds
param attack_range: meters
initial surface
exposed_actions {scale_transition_time: {op: scale_active_timer, allowed_on_event: emerge_start}}
arrival {exit_range: attack_range, check_lock_under_waypoint: true}
combat {idle_touch_radius_multiplier: 10, reaches_hidden_non_stealth: true, waypoint_immediate_research: true, defer_fight_end_drain: true}

rule timer_complete {
    on timer_complete -> surface {
        emit_event(event: emerge_finish)
    }
}

rule death {
    on death -> surface {
        emit_event(event: emerge_finish)
    }
}

state surface {
    on enter_moving -> burrowing
    on idle_to_attack -> surface pass_through
}

state burrowing {
    phase transitioning
    overlay lock_agent()
    overlay suspend_skills()
    enter start_timer(duration: enter)
    enter emit_event(event: burrow_start)
    on timer_complete -> underground {
        emit_event(event: burrow_finish)
    }
    on death -> surface
}

state underground {
    phase active
    export_states [underground]
    overlay rvo_channel(channel: {kind: subterranean})
    overlay visibility(visibility: hide)
    overlay suppress_main_attack()
    on leave_moving -> emerging_hidden
    on fight_exit -> surface {
        keep_agent_locked()
    }
}

state emerging_hidden {
    phase transitioning
    overlay lock_agent()
    overlay suspend_skills()
    overlay rvo_channel(channel: {kind: subterranean})
    overlay visibility(visibility: hide)
    enter start_timer(duration: exit, milestone: exit_keep)
    enter emit_event(event: emerge_start)
    on timer_milestone -> emerging_visible
    use timer_complete
    use death
}

state emerging_visible {
    phase transitioning
    overlay lock_agent()
    overlay suspend_skills()
    overlay rvo_channel(channel: {kind: subterranean})
    use timer_complete
    use death
}
")
    }

    #[must_use]
    pub fn with_equipment_json(mut self, slug: impl Into<String>, raw_json: &str) -> Self {
        let spec: EquipmentSpec =
            decode_rule(raw_json).unwrap_or_else(|e| panic!("invalid test equipment JSON: {e}"));
        self.rules.equipments.insert(slug.into(), spec);
        self
    }

    #[must_use]
    pub fn with_power_json(mut self, slug: impl Into<String>, raw_json: &str) -> Self {
        let spec: TacticSpec =
            decode_rule(raw_json).unwrap_or_else(|e| panic!("invalid test power JSON: {e}"));
        self.rules.tactics.insert(slug.into(), spec);
        self
    }

    /// Registers a standard waypoint beacon power (`slug`) for movement tests.
    #[must_use]
    pub fn with_waypoint_power(self, slug: impl Into<String>) -> Self {
        self.with_power_json(
            slug,
            r#"{
                "cooldown": {"initial": 0, "spent": 0},
                "card": {"supply": 0},
                "deployment": {
                    "positions": 3,
                    "shape": {"type": "path", "width": 40, "max_segment": 200},
                    "map_rule": "contained"
                },
                "effect": {"category": "waypoint"}
            }"#,
        )
    }

    #[must_use]
    pub fn with_perk_json(mut self, slug: impl Into<String>, raw_json: &str) -> Self {
        let spec: PerkSpec =
            decode_rule(raw_json).unwrap_or_else(|e| panic!("invalid test perk JSON: {e}"));
        self.rules.perks.insert(slug.into(), spec);
        self
    }

    #[must_use]
    pub fn with_variant_json(
        mut self,
        unit_slug: &str,
        variant_slug: impl Into<String>,
        raw_json: &str,
    ) -> Self {
        let spec: VariantSpec =
            decode_rule(raw_json).unwrap_or_else(|e| panic!("invalid test variant JSON: {e}"));
        let unit = self
            .rules
            .units
            .get_mut(unit_slug)
            .unwrap_or_else(|| panic!("unknown test unit {unit_slug:?}"));
        unit.variants.insert(variant_slug.into(), spec);
        self
    }

    /// Mutates the underlying `PackRules` directly for specialized edge tests.
    #[must_use]
    pub fn with_rules_mut(mut self, f: impl FnOnce(&mut PackRules)) -> Self {
        f(&mut self.rules);
        self
    }

    /// Validates and constructs an in-memory [`ModPack`].
    ///
    /// # Errors
    ///
    /// Returns a validation error if the manifest or rules are invalid.
    pub fn try_build(self) -> Result<ModPack, String> {
        ModPack::from_manifest_and_rules(self.manifest, self.rules)
    }

    /// Validates and constructs an in-memory [`ModPack`], panicking on failure.
    #[must_use]
    pub fn build(self) -> ModPack {
        self.try_build()
            .unwrap_or_else(|e| panic!("test pack failed validation: {e}"))
    }

    /// Writes this pack as a canonical `ModPack` v2 directory tree under `dir`
    /// (for directory-loader, overlay, `.mpack`, and CLI boundary tests).
    ///
    /// # Errors
    ///
    /// Returns an error if validation or filesystem writes fail.
    pub fn write_to_dir(&self, dir: &Path) -> Result<PathBuf, String> {
        self.manifest.validate()?;
        self.rules.validate()?;

        write_yaml(&dir.join("pack.yaml"), &self.manifest)?;
        let rules_dir = dir.join("rules");
        write_yaml(&rules_dir.join("world.yaml"), &self.rules.world)?;

        for (slug, unit) in &self.rules.units {
            write_yaml(
                &rules_dir
                    .join("entities/units")
                    .join(format!("{slug}.yaml")),
                unit,
            )?;
        }
        for (slug, structure) in &self.rules.structures {
            write_yaml(
                &rules_dir
                    .join("entities/structures")
                    .join(format!("{slug}.yaml")),
                structure,
            )?;
        }
        for (slug, contraption) in &self.rules.contraptions {
            write_yaml(
                &rules_dir
                    .join("entities/contraptions")
                    .join(format!("{slug}.yaml")),
                contraption,
            )?;
        }
        for slug in self.rules.behaviors.keys() {
            let source = self
                .sources
                .get(slug)
                .ok_or_else(|| format!("directory fixture {slug} requires with_fsm"))?;
            let dir = rules_dir.join("behaviors");
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            fs::write(dir.join(format!("{slug}.fsm")), source).map_err(|e| e.to_string())?;
        }
        for (slug, item) in &self.rules.equipments {
            write_yaml(
                &rules_dir
                    .join("entities/equipments")
                    .join(format!("{slug}.yaml")),
                item,
            )?;
        }
        for (slug, item) in &self.rules.perks {
            write_yaml(
                &rules_dir
                    .join("entities/perks")
                    .join(format!("{slug}.yaml")),
                item,
            )?;
        }
        for (slug, item) in &self.rules.tactics {
            write_yaml(
                &rules_dir
                    .join("entities/tactics")
                    .join(format!("{slug}.yaml")),
                item,
            )?;
        }
        for (slug, map) in &self.rules.maps {
            write_yaml(&rules_dir.join("maps").join(format!("{slug}.yaml")), map)?;
        }
        for (slug, mode) in &self.rules.modes {
            let mode_dir = dir.join("modes").join(slug);
            fs::create_dir_all(&mode_dir).map_err(|e| e.to_string())?;
            for (name, source) in &mode.scripts {
                if !name
                    .strip_suffix(".star")
                    .is_some_and(crate::skills::is_valid_skill_slug)
                {
                    return Err(format!("invalid mode script filename {name:?}"));
                }
                fs::write(mode_dir.join(name), source).map_err(|e| e.to_string())?;
            }
            write_yaml(&mode_dir.join("economy.yaml"), &mode.economy)?;
            write_yaml(&mode_dir.join("opening.yaml"), &mode.opening)?;
            write_yaml(&mode_dir.join("reinforcements.yaml"), &mode.reinforcements)?;
        }
        Ok(dir.to_path_buf())
    }
}

pub(crate) fn write_yaml(path: &Path, value: &impl serde::Serialize) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let val = serde_json::to_value(value)
        .map_err(|e| format!("cannot serialize {}: {e}", path.display()))?;
    let mut body = String::new();
    format_yaml_value(&val, 0, &mut body);
    body.push('\n');
    fs::write(path, body).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn format_yaml_key(k: &str) -> String {
    let bare = !k.is_empty()
        && k != "<<"
        && !k.starts_with(['-', '.'])
        && k.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if bare {
        k.to_owned()
    } else {
        serde_json::to_string(k).expect("string serializes")
    }
}

fn format_yaml_scalar(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => "null".to_owned(),
        serde_json::Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => serde_json::to_string(s).expect("string serializes"),
        serde_json::Value::Array(items) if items.is_empty() => "[]".to_owned(),
        serde_json::Value::Object(map) if map.is_empty() => "{}".to_owned(),
        _ => unreachable!("scalar or empty container expected"),
    }
}

fn format_yaml_value(v: &serde_json::Value, indent: usize, out: &mut String) {
    use std::fmt::Write as _;
    let pad = " ".repeat(indent);
    match v {
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => out.push_str(&format_yaml_scalar(v)),
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                }
                match item {
                    serde_json::Value::Object(map) if !map.is_empty() => {
                        let mut sub = String::new();
                        format_yaml_value(item, indent + 2, &mut sub);
                        let mut lines = sub.lines();
                        if let Some(first) = lines.next() {
                            let _ = write!(out, "{pad}- {}", first.trim_start());
                            for rest in lines {
                                out.push('\n');
                                out.push_str(rest);
                            }
                        }
                    }
                    serde_json::Value::Array(inner) if !inner.is_empty() => {
                        let _ = writeln!(out, "{pad}-");
                        format_yaml_value(item, indent + 2, out);
                    }
                    _ => {
                        let _ = write!(out, "{pad}- {}", format_yaml_scalar(item));
                    }
                }
            }
        }
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            for (idx, (k, val)) in map.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                }
                let fk = format_yaml_key(k);
                match val {
                    serde_json::Value::Object(sub) if !sub.is_empty() => {
                        let _ = writeln!(out, "{pad}{fk}:");
                        format_yaml_value(val, indent + 2, out);
                    }
                    serde_json::Value::Array(sub) if !sub.is_empty() => {
                        let _ = writeln!(out, "{pad}{fk}:");
                        format_yaml_value(val, indent + 2, out);
                    }
                    _ => {
                        let _ = write!(out, "{pad}{fk}: {}", format_yaml_scalar(val));
                    }
                }
            }
        }
    }
}

/// Fluent builder for minimal neutral [`UnitSpec`] instances.
#[derive(Debug, Clone)]
pub struct TestUnitBuilder {
    spec: UnitSpec,
}

impl TestUnitBuilder {
    /// Single-member ground melee unit (`life = 15000`, `speed = 14`, `range = 1`).
    #[must_use]
    pub fn melee() -> Self {
        Self {
            spec: UnitSpec {
                deployable: true,
                wears_equipment: true,
                max_level: 9,
                research_limit: None,
                formation: FormationConfig {
                    members: 1,
                    slot_size: 20.0,
                    footprint: FormationFootprint {
                        width: 20.0,
                        depth: 20.0,
                    },
                },
                domain: UnitDomain::Ground,
                size: UnitSize::Medium,
                max_life: 15_000,
                collision_radius: 10.0,
                move_speed: 14.0,
                rotate_speed: 120.0,
                has_body: true,
                free_move: false,
                mech_search: false,
                locomotion: None,
                rvo: RvoConfig {
                    outer_radius: 12.0,
                    inner_radius: 8.0,
                    size: RvoSize::Xl,
                    collider_priority: 8,
                    priority: 0.005,
                },
                price: Some(UnitPriceSpec {
                    supply: 200,
                    upgrade_supply: None,
                    unlock_supply: 0,
                }),
                experience: default_experience(),
                core_score: ScalarOrByLevel::Scalar(200),
                skill_slots: BTreeMap::from([(
                    "main".to_owned(),
                    default_main_slot(
                        true,
                        1.0,
                        3_000,
                        AttackTargets {
                            ground: true,
                            air: false,
                        },
                    ),
                )]),
                technologies: BTreeMap::new(),
                variants: BTreeMap::new(),
            },
        }
    }

    /// Single-member ground ranged projectile unit (`life = 4000`, `speed = 10`, `range = 100`).
    #[must_use]
    pub fn ranged() -> Self {
        Self {
            spec: UnitSpec {
                deployable: true,
                wears_equipment: true,
                max_level: 9,
                research_limit: None,
                formation: FormationConfig {
                    members: 1,
                    slot_size: 20.0,
                    footprint: FormationFootprint {
                        width: 20.0,
                        depth: 20.0,
                    },
                },
                domain: UnitDomain::Ground,
                size: UnitSize::Medium,
                max_life: 4_000,
                collision_radius: 6.0,
                move_speed: 10.0,
                rotate_speed: 120.0,
                has_body: true,
                free_move: false,
                mech_search: false,
                locomotion: None,
                rvo: RvoConfig {
                    outer_radius: 8.0,
                    inner_radius: 6.0,
                    size: RvoSize::L,
                    collider_priority: 6,
                    priority: 0.006,
                },
                price: Some(UnitPriceSpec {
                    supply: 100,
                    upgrade_supply: None,
                    unlock_supply: 0,
                }),
                experience: default_experience(),
                core_score: ScalarOrByLevel::Scalar(100),
                skill_slots: BTreeMap::from([(
                    "main".to_owned(),
                    default_main_slot(
                        false,
                        100.0,
                        800,
                        AttackTargets {
                            ground: true,
                            air: true,
                        },
                    ),
                )]),
                technologies: BTreeMap::new(),
                variants: BTreeMap::new(),
            },
        }
    }

    /// Single-member air projectile unit (`life = 3000`, `speed = 14`, `range = 80`).
    #[must_use]
    pub fn air() -> Self {
        let mut b = Self::ranged();
        b.spec.domain = UnitDomain::Air;
        b.spec.max_life = 3_000;
        b.spec.collision_radius = 5.0;
        b.spec.move_speed = 14.0;
        b.spec.rvo.outer_radius = 6.0;
        b.spec.rvo.inner_radius = 4.0;
        b.main_skill_mut().range = 80.0;
        b
    }

    #[must_use]
    pub fn deployable(mut self, deployable: bool) -> Self {
        self.spec.deployable = deployable;
        if !deployable {
            self.spec.price = None;
        }
        self
    }

    #[must_use]
    pub fn max_level(mut self, max_level: u32) -> Self {
        self.spec.max_level = max_level;
        self
    }

    #[must_use]
    pub fn life(mut self, max_life: i64) -> Self {
        self.spec.max_life = max_life;
        self
    }

    #[must_use]
    pub fn speed(mut self, move_speed: f64) -> Self {
        self.spec.move_speed = move_speed;
        self
    }

    #[must_use]
    pub fn collision_radius(mut self, radius: f64) -> Self {
        self.spec.collision_radius = radius;
        self
    }

    #[must_use]
    pub fn has_body(mut self, has_body: bool) -> Self {
        self.spec.has_body = has_body;
        self
    }

    #[must_use]
    pub fn mech_search(mut self, mech_search: bool) -> Self {
        self.spec.mech_search = mech_search;
        self
    }

    #[must_use]
    pub fn range(mut self, range: f64) -> Self {
        self.main_skill_mut().range = range;
        self
    }

    #[must_use]
    pub fn min_range(mut self, min_range: f64) -> Self {
        self.main_skill_mut().min_range = min_range;
        self
    }

    #[must_use]
    pub fn targets(mut self, ground: bool, air: bool) -> Self {
        self.main_skill_mut().targets = AttackTargets { ground, air };
        self
    }

    #[must_use]
    pub fn quick_switch_target(mut self, enabled: bool) -> Self {
        self.main_skill_mut().quick_switch_target = enabled;
        self
    }

    #[must_use]
    pub fn timing(
        mut self,
        interval: f64,
        prepare: f64,
        attack_point: f64,
        backswing: f64,
        cooling: f64,
    ) -> Self {
        self.main_skill_mut().timing = AttackTiming {
            interval,
            interval_offset: 0.0,
            prepare,
            attack_point,
            backswing,
            cooling,
        };
        self
    }

    #[must_use]
    pub fn damage(mut self, value: i64) -> Self {
        self.main_skill_mut().on_hit = vec![SkillEffectEntry::Damage(DamageEffect {
            amount: DamageAmount::Flat { value },
            shield_override: None,
            ignites_oil: false,
        })];
        self
    }

    #[must_use]
    pub fn group_topology(
        mut self,
        per_skill: u32,
        fusillade: bool,
        allow_same_target: bool,
    ) -> Self {
        let topo = &mut self.spec.skill_slots.get_mut("main").unwrap().topology;
        topo.layout = WeaponLayout::Group;
        topo.per_skill = Some(per_skill);
        topo.fusillade = Some(fusillade);
        topo.allow_same_target = Some(allow_same_target);
        self
    }

    #[must_use]
    pub fn standalone_topology(mut self) -> Self {
        let topo = &mut self.spec.skill_slots.get_mut("main").unwrap().topology;
        topo.layout = WeaponLayout::Standalone;
        topo.per_skill = Some(1);
        self
    }

    #[must_use]
    pub fn with_slot_json(mut self, slot_id: impl Into<String>, raw_json: &str) -> Self {
        let slot: SkillSlotSpec =
            decode_rule(raw_json).unwrap_or_else(|e| panic!("invalid test skill slot JSON: {e}"));
        self.spec.skill_slots.insert(slot_id.into(), slot);
        self
    }

    #[must_use]
    pub fn locomotion(mut self, locomotion: UnitLocomotionSpec) -> Self {
        self.spec.locomotion = Some(locomotion);
        self
    }

    #[must_use]
    pub fn with_tech(mut self, slug: impl Into<String>, tech: TechSpec) -> Self {
        self.spec.technologies.insert(slug.into(), tech);
        self
    }

    #[must_use]
    pub fn with_tech_json(self, slug: impl Into<String>, raw_json: &str) -> Self {
        let tech: TechSpec =
            decode_rule(raw_json).unwrap_or_else(|e| panic!("invalid test tech JSON: {e}"));
        self.with_tech(slug, tech)
    }

    #[must_use]
    pub fn build(self) -> UnitSpec {
        self.spec
    }

    fn main_skill_mut(&mut self) -> &mut SkillSpec {
        self.spec
            .skill_slots
            .get_mut("main")
            .and_then(|s| s.skill.as_mut())
            .expect("test unit has main skill")
    }
}

/// Fluent builder for declarative [`UnitLocomotionSpec`] movement state
/// machines (symmetric timed, milestone reveal, or asymmetric immediate exit).
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct TestMovementBuilder {
    pub enter: f64,
    pub exit: Option<f64>,
    pub exit_reveal_at: Option<f64>,
    pub lock_agent: bool,
    pub suspend_skills: bool,
    pub suppress_main_attack: bool,
    pub rvo_channel: Option<crate::pack_rules::LocomotionRvoChannel>,
    pub retain_through_exit: bool,
    pub visibility: Option<crate::pack_rules::LocomotionVisibility>,
    pub exit_range: Option<f64>,
    pub check_lock_under_waypoint: bool,
    pub keep_locked_on_fight_exit: bool,
    pub defer_fight_end_drain: bool,
    pub idle_touch_mult: Option<i64>,
    pub idle_to_attack_passthrough: bool,
    pub enter_start: Option<&'static str>,
    pub enter_finish: Option<&'static str>,
    pub exit_start: Option<&'static str>,
    pub exit_finish: Option<&'static str>,
    pub notify_exit_finish_on_death: bool,
    pub active_state: Option<&'static str>,
    pub layer_held_state: Option<&'static str>,
    pub scale_enter_action: Option<&'static str>,
    pub scale_exit_action: Option<&'static str>,
}

impl TestMovementBuilder {
    /// Symmetric timed enter (`enter` s) and timed exit (`exit` s) movement FSM.
    #[must_use]
    pub fn timed(enter: f64, exit: f64) -> Self {
        Self {
            enter,
            exit: Some(exit),
            exit_reveal_at: None,
            lock_agent: true,
            suspend_skills: true,
            suppress_main_attack: true,
            rvo_channel: None,
            retain_through_exit: false,
            visibility: None,
            exit_range: None,
            check_lock_under_waypoint: false,
            keep_locked_on_fight_exit: false,
            defer_fight_end_drain: false,
            idle_touch_mult: None,
            idle_to_attack_passthrough: false,
            enter_start: None,
            enter_finish: None,
            exit_start: None,
            exit_finish: None,
            notify_exit_finish_on_death: false,
            active_state: None,
            layer_held_state: None,
            scale_enter_action: None,
            scale_exit_action: None,
        }
    }

    /// Asymmetric movement FSM: timed enter (`enter` s), immediate 0-tick exit.
    #[must_use]
    pub fn enter_only(enter: f64) -> Self {
        let mut b = Self::timed(enter, 0.0);
        b.exit = None;
        b
    }

    /// Template call referencing the canonical `burrow` movement template.
    #[must_use]
    pub fn burrow_call(
        enter: f64,
        exit: f64,
        exit_keep: f64,
        attack_range: f64,
    ) -> UnitLocomotionSpec {
        UnitLocomotionSpec::Template(BehaviorTemplateRef {
            template: "burrow".to_owned(),
            params: BTreeMap::from([
                ("enter".to_owned(), BehaviorParamValue::Float(enter)),
                ("exit".to_owned(), BehaviorParamValue::Float(exit)),
                ("exit_keep".to_owned(), BehaviorParamValue::Float(exit_keep)),
                (
                    "attack_range".to_owned(),
                    BehaviorParamValue::Float(attack_range),
                ),
            ]),
        })
    }

    #[must_use]
    pub fn isolated_channel(mut self, name: &str) -> Self {
        self.rvo_channel = Some(crate::pack_rules::LocomotionRvoChannel::Isolated {
            channel: name.to_owned(),
        });
        self
    }

    #[must_use]
    pub fn visibility(mut self, vis: crate::pack_rules::LocomotionVisibility) -> Self {
        self.visibility = Some(vis);
        self
    }

    #[must_use]
    pub fn exit_reveal_at(mut self, seconds: f64) -> Self {
        self.exit_reveal_at = Some(seconds);
        self
    }

    #[must_use]
    pub fn exit_range(mut self, meters: f64) -> Self {
        self.exit_range = Some(meters);
        self
    }

    /// Builds an inline [`UnitLocomotionSpec::Inline`] movement state machine.
    #[must_use]
    pub fn build(self) -> UnitLocomotionSpec {
        let mut states = BTreeMap::new();
        let mut transitions = Vec::new();
        let mut exposed_actions = BTreeMap::new();
        states.insert("resting".to_owned(), MovementStateSpec::default());

        self.build_enter(&mut states, &mut transitions, &mut exposed_actions);
        self.build_active(&mut states);
        self.build_exit(&mut states, &mut transitions, &mut exposed_actions);

        if self.keep_locked_on_fight_exit {
            transitions.push(edge(
                TransitionFrom::Single("active".to_owned()),
                MovementTrigger::FightExit,
                MovementTransitionMode::Normal,
                vec![MovementActionSpec::KeepAgentLocked {}],
                "resting",
            ));
        }
        if self.idle_to_attack_passthrough {
            transitions.push(edge(
                TransitionFrom::Single("resting".to_owned()),
                MovementTrigger::IdleToAttack,
                MovementTransitionMode::PassThrough,
                Vec::new(),
                "resting",
            ));
        }

        UnitLocomotionSpec::Inline(Box::new(MovementMachineSpec {
            initial: "resting".to_owned(),
            states,
            transitions,
            exposed_actions,
            arrival: MovementArrivalSpec {
                exit_range: self.exit_range.map(ParamSlot::lit),
                check_lock_under_waypoint: ParamSlot::lit(self.check_lock_under_waypoint),
            },
            combat: MovementCombatSpec {
                idle_touch_radius_multiplier: self.idle_touch_mult.map(ParamSlot::lit),
                reaches_hidden_non_stealth: ParamSlot::lit(false),
                waypoint_immediate_research: ParamSlot::lit(false),
                defer_fight_end_drain: ParamSlot::lit(self.defer_fight_end_drain),
            },
        }))
    }

    fn transition_overlays(&self, include_channel: bool) -> Vec<MovementOverlaySpec> {
        let mut overlays = Vec::new();
        if self.lock_agent {
            overlays.push(MovementOverlaySpec::LockAgent {});
        }
        if self.suspend_skills {
            overlays.push(MovementOverlaySpec::SuspendSkills {});
        }
        if include_channel && let Some(ch) = &self.rvo_channel {
            overlays.push(MovementOverlaySpec::RvoChannel {
                channel: ch.clone(),
            });
        }
        overlays
    }

    fn build_enter(
        &self,
        states: &mut BTreeMap<String, MovementStateSpec>,
        transitions: &mut Vec<MovementTransitionSpec>,
        exposed_actions: &mut BTreeMap<String, MovementExposedActionSpec>,
    ) {
        let mut on_enter = vec![MovementActionSpec::StartTimer {
            duration: ParamSlot::lit(self.enter),
            milestone: None,
        }];
        register_scale_event(
            &mut on_enter,
            exposed_actions,
            self.enter_start
                .or_else(|| self.scale_enter_action.map(|_| "enter_start")),
            self.scale_enter_action,
        );
        states.insert(
            "entering".to_owned(),
            MovementStateSpec {
                phase: MovementStatePhase::Transitioning,
                export_states: Vec::new(),
                overlays: self.transition_overlays(false),
                on_enter,
            },
        );
        transitions.push(edge(
            TransitionFrom::Single("resting".to_owned()),
            MovementTrigger::EnterMoving,
            MovementTransitionMode::Normal,
            Vec::new(),
            "entering",
        ));
        transitions.push(edge(
            TransitionFrom::Single("entering".to_owned()),
            MovementTrigger::TimerComplete,
            MovementTransitionMode::Normal,
            opt_emit(self.enter_finish),
            "active",
        ));
    }

    fn build_active(&self, states: &mut BTreeMap<String, MovementStateSpec>) {
        let mut overlays = Vec::new();
        if let Some(ch) = &self.rvo_channel {
            overlays.push(MovementOverlaySpec::RvoChannel {
                channel: ch.clone(),
            });
        }
        if let Some(vis) = self.visibility {
            overlays.push(MovementOverlaySpec::Visibility { visibility: vis });
        }
        if self.suppress_main_attack {
            overlays.push(MovementOverlaySpec::SuppressMainAttack {});
        }
        let mut export_states = Vec::new();
        if let Some(s) = self.active_state {
            export_states.push(s.to_owned());
        }
        if let Some(s) = self.layer_held_state
            && !export_states.iter().any(|x| x == s)
        {
            export_states.push(s.to_owned());
        }
        states.insert(
            "active".to_owned(),
            MovementStateSpec {
                phase: MovementStatePhase::Active,
                export_states,
                overlays,
                on_enter: Vec::new(),
            },
        );
    }

    fn build_exit(
        &self,
        states: &mut BTreeMap<String, MovementStateSpec>,
        transitions: &mut Vec<MovementTransitionSpec>,
        exposed_actions: &mut BTreeMap<String, MovementExposedActionSpec>,
    ) {
        let Some(exit_dur) = self.exit else {
            transitions.push(edge(
                TransitionFrom::Single("active".to_owned()),
                MovementTrigger::LeaveMoving,
                MovementTransitionMode::Normal,
                opt_emit(self.exit_finish),
                "resting",
            ));
            return;
        };

        let base_overlays = self.transition_overlays(self.retain_through_exit);
        let exit_exports: Vec<String> = self
            .layer_held_state
            .filter(|_| self.retain_through_exit && self.rvo_channel.is_some())
            .map(|s| vec![s.to_owned()])
            .unwrap_or_default();

        let mut on_enter = vec![MovementActionSpec::StartTimer {
            duration: ParamSlot::lit(exit_dur),
            milestone: self.exit_reveal_at.map(ParamSlot::lit),
        }];
        register_scale_event(
            &mut on_enter,
            exposed_actions,
            self.exit_start
                .or_else(|| self.scale_exit_action.map(|_| "exit_start")),
            self.scale_exit_action,
        );
        let mut entry_overlays = base_overlays.clone();
        if self.exit_reveal_at.is_some()
            && let Some(vis) = self.visibility
        {
            entry_overlays.push(MovementOverlaySpec::Visibility { visibility: vis });
        }
        states.insert(
            "exiting".to_owned(),
            MovementStateSpec {
                phase: MovementStatePhase::Transitioning,
                export_states: exit_exports.clone(),
                overlays: entry_overlays,
                on_enter,
            },
        );
        transitions.push(edge(
            TransitionFrom::Single("active".to_owned()),
            MovementTrigger::LeaveMoving,
            MovementTransitionMode::Normal,
            Vec::new(),
            "exiting",
        ));

        let exit_from = if self.exit_reveal_at.is_some() {
            states.insert(
                "exiting_revealed".to_owned(),
                MovementStateSpec {
                    phase: MovementStatePhase::Transitioning,
                    export_states: exit_exports,
                    overlays: base_overlays,
                    on_enter: Vec::new(),
                },
            );
            transitions.push(edge(
                TransitionFrom::Single("exiting".to_owned()),
                MovementTrigger::TimerMilestone,
                MovementTransitionMode::Normal,
                Vec::new(),
                "exiting_revealed",
            ));
            TransitionFrom::Many(vec!["exiting".to_owned(), "exiting_revealed".to_owned()])
        } else {
            TransitionFrom::Single("exiting".to_owned())
        };
        let finish_actions = opt_emit(self.exit_finish);
        transitions.push(edge(
            exit_from.clone(),
            MovementTrigger::TimerComplete,
            MovementTransitionMode::Normal,
            finish_actions.clone(),
            "resting",
        ));
        if self.notify_exit_finish_on_death && !finish_actions.is_empty() {
            transitions.push(edge(
                exit_from,
                MovementTrigger::Death,
                MovementTransitionMode::Normal,
                finish_actions,
                "resting",
            ));
        }
    }
}

fn register_scale_event(
    on_enter: &mut Vec<MovementActionSpec>,
    exposed_actions: &mut BTreeMap<String, MovementExposedActionSpec>,
    event: Option<&str>,
    action: Option<&str>,
) {
    let Some(ev) = event else {
        return;
    };
    on_enter.push(MovementActionSpec::EmitEvent {
        event: ev.to_owned(),
    });
    if let Some(act) = action {
        exposed_actions.insert(
            act.to_owned(),
            MovementExposedActionSpec {
                op: MovementExposedOp::ScaleActiveTimer,
                allowed_on_event: ev.to_owned(),
            },
        );
    }
}

fn edge(
    from: TransitionFrom,
    on: MovementTrigger,
    mode: MovementTransitionMode,
    actions: Vec<MovementActionSpec>,
    to: &str,
) -> MovementTransitionSpec {
    MovementTransitionSpec {
        from,
        on,
        mode,
        actions,
        to: to.to_owned(),
    }
}

fn opt_emit(event: Option<&str>) -> Vec<MovementActionSpec> {
    event
        .map(|ev| MovementActionSpec::EmitEvent {
            event: ev.to_owned(),
        })
        .into_iter()
        .collect()
}

fn region(kind: MapRegionType, x: i64, y: i64, width: i64, height: i64) -> MapRegionSpec {
    MapRegionSpec {
        kind,
        x,
        y,
        width,
        height,
    }
}

fn placed_structure(structure_type: &str, slot: &str, x: i64, y: i64) -> MapStructureSpec {
    MapStructureSpec {
        structure_type: structure_type.to_owned(),
        slot: slot.to_owned(),
        x,
        y,
    }
}

/// Standard 1v1 spatial map definition shared by synthetic test packs.
#[must_use]
pub fn default_standard_1v1_map() -> MapSpec {
    MapSpec {
        regions: BTreeMap::from([
            (
                "south_main".to_owned(),
                region(MapRegionType::Main, -300, -310, 600, 300),
            ),
            (
                "north_main".to_owned(),
                region(MapRegionType::Main, -300, 10, 600, 300),
            ),
            (
                "north_west_flank".to_owned(),
                region(MapRegionType::Flank, -360, 10, 60, 300),
            ),
            (
                "north_east_flank".to_owned(),
                region(MapRegionType::Flank, 300, 10, 60, 300),
            ),
            (
                "south_west_flank".to_owned(),
                region(MapRegionType::Flank, -360, -310, 60, 300),
            ),
            (
                "south_east_flank".to_owned(),
                region(MapRegionType::Flank, 300, -310, 60, 300),
            ),
        ]),
        slots: BTreeMap::from([
            (
                "south".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::North,
                    regions: vec![
                        "south_main".to_owned(),
                        "north_west_flank".to_owned(),
                        "north_east_flank".to_owned(),
                    ],
                },
            ),
            (
                "north".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::South,
                    regions: vec![
                        "north_main".to_owned(),
                        "south_east_flank".to_owned(),
                        "south_west_flank".to_owned(),
                    ],
                },
            ),
        ]),
        structures: BTreeMap::from([
            (
                "south_energy".to_owned(),
                placed_structure("energy_tower", "south", -140, -170),
            ),
            (
                "south_research".to_owned(),
                placed_structure("research_center", "south", 140, -170),
            ),
            (
                "north_research".to_owned(),
                placed_structure("research_center", "north", -140, 170),
            ),
            (
                "north_energy".to_owned(),
                placed_structure("energy_tower", "north", 140, 170),
            ),
        ]),
        structure_order: vec![
            "south_energy".to_owned(),
            "south_research".to_owned(),
            "north_research".to_owned(),
            "north_energy".to_owned(),
        ],
        crystals: Vec::new(),
    }
}

fn default_world() -> WorldSpec {
    WorldSpec {
        tick_rate: 20,
        max_fight_ticks: 2360,
        default_research_limit: 4,
        super_deployment: SuperDeploymentSpec {
            travel_time: 8.0,
            life_rate: 0.4,
        },
        core_score_rates: CoreScoreRatesSpec {
            support: 0.25,
            rebirth: 0.25,
            team_changed: 0.25,
        },
        ground_fire: GroundFireSpec {
            damage: 50,
            interval: 0.2,
        },
        experience: ExperienceSpec {
            assist_kill_exp_rate: 1.0,
            assist_exp_range: 65,
        },
    }
}

/// Default tower strengthen levels (`0..=4`) matching the standard curve.
#[must_use]
pub fn default_tower_levels() -> Vec<TowerLevelSpec> {
    vec![
        TowerLevelSpec {
            life_add: 0,
            loss_buff: "tower_loss_lv0".to_owned(),
            loss_duration: 9.0,
            supply: None,
        },
        TowerLevelSpec {
            life_add: 20_000,
            loss_buff: "tower_loss_lv1".to_owned(),
            loss_duration: 7.0,
            supply: Some(100),
        },
        TowerLevelSpec {
            life_add: 36_000,
            loss_buff: "tower_loss_lv2".to_owned(),
            loss_duration: 5.0,
            supply: Some(150),
        },
        TowerLevelSpec {
            life_add: 72_000,
            loss_buff: "tower_loss_lv3".to_owned(),
            loss_duration: 3.0,
            supply: Some(250),
        },
        TowerLevelSpec {
            life_add: 104_000,
            loss_buff: "tower_loss_lv4".to_owned(),
            loss_duration: 1.0,
            supply: Some(300),
        },
    ]
}

/// Default tower destruction debuff specification.
#[must_use]
pub const fn default_tower_destroyed_buff() -> TowerDestroyedBuffSpec {
    TowerDestroyedBuffSpec {
        divide: 1,
        additive: true,
        affects_structures: true,
        move_speed_rate: -0.8,
        damage_rate: -0.9,
        amplify_damage_rate: 0.5,
    }
}

fn default_tower() -> StructureSpec {
    StructureSpec::Tower {
        footprint: Footprint {
            width: 20,
            depth: 20,
        },
        max_life: 3_000,
        exp: 100,
        radius: 10.0,
        collision_enabled: true,
        levels: vec![TowerLevelSpec {
            life_add: 0,
            loss_buff: "tower_loss_lv0".to_owned(),
            loss_duration: 9.0,
            supply: None,
        }],
        destroyed_buff: default_tower_destroyed_buff(),
        actions: BTreeMap::new(),
        upgrades: BTreeMap::new(),
    }
}

fn default_wall() -> StructureSpec {
    StructureSpec::Fortification {
        footprint: Footprint {
            width: 60,
            depth: 10,
        },
        segment_offsets: vec![-24.0, -12.0, 0.0, 12.0, 24.0],
        recovers: 50,
        max_life: 1_200,
        rotate_speed: 120.0,
        exp: 6,
        collider_priority: 5,
        radius: 4.0,
        enable_block: true,
        affected_by_tower_buff: false,
        enable_search_target: false,
        skill_slots: BTreeMap::new(),
        behaviors: Vec::new(),
    }
}

fn default_experience() -> UnitExperienceSpec {
    UnitExperienceSpec {
        upgrade_exp: vec![800, 1600, 2400, 3200, 4000, 4800, 5600, 6400],
        loot_exp: vec![200, 400, 600, 800, 1000, 1200, 1400, 1600, 1800],
    }
}

fn default_main_slot(
    melee: bool,
    range: f64,
    damage: i64,
    targets: AttackTargets,
) -> SkillSlotSpec {
    SkillSlotSpec {
        order: 0,
        unlock: SlotUnlock::Always,
        initially_locked: false,
        deferred_on_travel: false,
        scheduling: SlotScheduling::Primary,
        topology: SlotTopology::single(vec![0]),
        range_source: RangeSource::Own,
        group: None,
        overrides: None,
        modifier_group: None,
        policy: None,
        skill: Some(SkillSpec {
            targets,
            min_range: 0.0,
            range,
            attack_half_angle: 45.0,
            lock_target: true,
            quick_switch_target: false,
            melee,
            crosses_shields: false,
            extra_shield_range: 0.0,
            timing: AttackTiming {
                interval: 1.0,
                interval_offset: 0.1,
                prepare: 0.2,
                attack_point: 0.1,
                backswing: 0.0,
                cooling: 0.1,
            },
            delivery: if melee {
                SkillDelivery::Instant
            } else {
                SkillDelivery::Projectile {
                    count: 1,
                    release_interval: 0.0,
                    speed: 200.0,
                    target_offset_radius: 0.0,
                    evenly_allocate_targets: false,
                    extra_search_range: 0.0,
                    pre_flight_height: 0.0,
                    simulated_motion: false,
                    interceptible: false,
                    max_life: 0,
                    projectile_strength: crate::skills::DEFAULT_PROJECTILE_STRENGTH,
                }
            },
            origin: ImpactOrigin::Target,
            splash_radius: if melee { 5.0 } else { 0.0 },
            windup_interrupt: WindupInterrupt::TargetAndAngle,
            retained_reaches_stealth: false,
            shield_blocks_center: true,
            wave: None,
            damage_multipliers: Vec::new(),
            on_cast: Vec::new(),
            on_hit: vec![SkillEffectEntry::Damage(DamageEffect {
                amount: DamageAmount::Flat { value: damage },
                shield_override: None,
                ignites_oil: false,
            })],
        }),
    }
}

/// Neutral fixture policy. A sandbox can drop or replace any of these entities.
#[must_use]
pub fn test_pool_script(single: &[&str], limited: &[&str]) -> String {
    format!(
        r"
def initialize(catalog):
    for card in {single:?}:
        if catalog.contains(card):
            catalog.override_repeatable(card, False)

def refresh(catalog, pool, players, rng, round):
    pass

def eligible_cards(catalog, cards, round, previous):
    return [c for c in cards if round <= 10 or c not in {limited:?}]

def on_choose(catalog, pool, card):
    if not catalog.repeatable(card):
        pool.remove(card)
"
    )
}

fn default_mode() -> ModeRulesSpec {
    ModeRulesSpec {
        scripts: BTreeMap::from([(
            "mode.star".into(),
            test_pool_script(&["tactical_officer"], &["tactical_officer"]),
        )]),
        economy: EconomyModeSpec {
            technology_repeat_step: 200,
            reinforce_decline: 50,
            round_supply: RoundSupply {
                first: 200,
                increase: 200,
                max: 4000,
            },
        },
        opening: OpeningModeSpec {
            default_scenario: "arena_default".to_owned(),
            starters: BTreeMap::from([(
                "starter_a".to_owned(),
                StarterSpec {
                    units: vec!["melee".to_owned(), "ranged".to_owned()],
                    core_hp_delta: 0,
                },
            )]),
            specialists: BTreeMap::new(),
            scenario_defaults: ScenarioDefaultsSpec {
                slots: Some(["south".to_owned(), "north".to_owned()]),
                structure_groups: vec!["group_1".to_owned()],
                centers: Some([Position { x: 0, y: -160 }, Position { x: 0, y: -160 }]),
                core_hp: vec![4000],
                max_round: Some(40),
            },
            scenarios: BTreeMap::from([(
                "arena_default".to_owned(),
                ScenarioSpec {
                    map: "arena_default".to_owned(),
                    slots: None,
                    structure_groups: None,
                    centers: None,
                    core_hp: None,
                    max_round: None,
                },
            )]),
            opening_structures: BTreeMap::from([(
                "group_1".to_owned(),
                vec![OpeningStructureSpec {
                    structure: "defensive_wall".to_owned(),
                    position: Position { x: 140, y: 105 },
                }],
            )]),
        },
        reinforcements: ReinforcementModeSpec {
            ordinary_count: 1,
            unit_count: 1,
            unit_cards: vec![UnitCardSpec {
                slug: "melee_1x_lv1@2".to_owned(),
                unit: "melee".to_owned(),
                squads: 1,
                level: 1,
                from_round: 2,
                supply: 100,
                retired: false,
            }],
            unit_decline_supply: BTreeMap::from([(2, 50)]),
            pools: BTreeMap::from([(
                "pool_1".to_owned(),
                UnitPoolSpec {
                    rounds: vec![2],
                    decline_supply: Vec::new(),
                },
            )]),
            weights: BTreeMap::from([(2, [100, 0, 0, 0])]),
            prevented: BTreeMap::new(),
            unit_cost_overrides: BTreeMap::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack_rules::LocomotionVisibility;

    #[test]
    fn minimal_pack_validates_in_memory_and_roundtrips_through_dir() {
        let builder = TestPackBuilder::minimal()
            .with_burrow_template()
            .with_unit_mut("melee", |u| {
                u.locomotion = Some(TestMovementBuilder::burrow_call(1.0, 1.5, 1.0, 30.0));
            });
        let in_mem = builder.clone().build();
        assert!(in_mem.rules.units.contains_key("melee"));
        assert!(in_mem.rules.units.contains_key("ranged"));
        assert!(in_mem.rules.units.contains_key("air"));

        let tmp = tempfile::tempdir().expect("tempdir");
        builder.write_to_dir(tmp.path()).expect("write_to_dir");
        let loaded = ModPack::load(tmp.path()).expect("ModPack::load");
        assert_eq!(in_mem.fingerprint, loaded.fingerprint);
    }

    #[test]
    fn movement_builder_supports_symmetric_milestone_and_asymmetric_topologies() {
        let mut sym = TestMovementBuilder::timed(0.5, 1.0)
            .isolated_channel("lane_a")
            .visibility(LocomotionVisibility::Hide)
            .exit_reveal_at(0.5)
            .exit_range(20.0);
        sym.retain_through_exit = true;
        sym.scale_enter_action = Some("scale_enter");
        sym.scale_exit_action = Some("scale_exit");

        let mut asym = TestMovementBuilder::enter_only(0.5)
            .isolated_channel("dash")
            .visibility(LocomotionVisibility::Stealth);
        asym.exit_finish = Some("dash_end");
        asym.scale_enter_action = Some("scale_dash");

        let pack = TestPackBuilder::minimal()
            .with_unit(
                "sym_unit",
                TestUnitBuilder::melee().locomotion(sym.build()).build(),
            )
            .with_unit(
                "asym_unit",
                TestUnitBuilder::melee().locomotion(asym.build()).build(),
            )
            .build();
        assert!(
            pack.rules
                .resolve_unit_locomotion("sym_unit")
                .unwrap()
                .is_some()
        );
        assert!(
            pack.rules
                .resolve_unit_locomotion("asym_unit")
                .unwrap()
                .is_some()
        );
    }
}
