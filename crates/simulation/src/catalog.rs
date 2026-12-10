//! Build-pinned pure-combat catalog exported via `mechcore rpc catalog`.

use std::collections::BTreeMap;

use mechcore_document::{
    CompiledCatalog, EconomyCatalog, Position,
    catalog::{
        construction_footprint, contraption_footprint, tower_footprint, tower_local_positions,
        unit_type_from_id,
    },
    economy_catalog::economy_catalog_with,
    fixed::q32_to_f64_rounded,
    names::{
        blueprint_name, commander_skill_name, energy_tower_skill_name, equipment_name,
        officer_name, unit_technology_name,
    },
    skill_effects::{oil_circle_template_mask, skill_lands_on, skill_schedule_landings},
    targets::{Targets, UnitSize},
};
use serde::Serialize;

use crate::{
    Error, Result, SimulationCatalog,
    data::{Channel, Correction, Index},
    fight::{APPEAR_TICKS, ExperienceTable, LOGIC_TICK_RATE, MAX_FIGHT_TICKS},
    layout::{
        BuffRow, CommanderSkillEffects, Constructions, Contraptions, SupportSkillRow,
        TerrainEffect, TerrainKind,
    },
    modifier::{
        AllCycle, Arrival, BuffReach, BuffSource, BuffTargets, BuffTrigger, DeadSummon,
        EnergyTowerSkillEffects, EquipmentEffects, GroupPurpose, Officer, OfficerEffects,
        ProductionLine, RecoveryState, StackCondition, Stacking, Technology, TechnologyEffects,
    },
    rules::{
        AttackConfig, AttackPath, BuffConfig, ExplosionDamage, ExtraWeaponConfig, ProductionLevel,
        RvoSize, SimulationConfig, SweepHitCap, UnitConfig, UnitConfigs, UnitDomain, WeaponArc,
        WeaponMode, WeaponMount,
    },
};

/// Returns the cached static catalog (combat + economy) for the embedded `GAME_VERSION`.
///
/// # Errors
///
/// Returns an error if any embedded config table fails validation or conversion.
pub fn combat_catalog() -> Result<serde_json::Value> {
    let catalog = SimulationCatalog::embedded()?;
    combat_catalog_with(catalog)
}

/// Returns the cached static catalog (combat + economy) JSON for an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns an error if any table fails validation or serialization.
pub fn combat_catalog_with(catalog: &SimulationCatalog) -> Result<serde_json::Value> {
    if let Some(cached) = catalog.combat_catalog_cache.get() {
        return Ok(cached.clone());
    }
    let value = catalog.document.scope(|| {
        let built = build_catalog(catalog)?;
        serde_json::to_value(built)
            .map_err(|error| Error::new(format!("cannot serialize combat catalog: {error}")))
    })?;
    let _ = catalog.combat_catalog_cache.set(value.clone());
    Ok(value)
}

#[derive(Serialize)]
struct CombatCatalog {
    version: String,
    build: String,
    constants: CombatConstants,
    units: BTreeMap<String, UnitSpec>,
    tower: TowerSpec,
    constructions: BTreeMap<String, ConstructionSpec>,
    contraptions: BTreeMap<String, ContraptionSpec>,
    battle_skills: BTreeMap<String, BattleSkillSpec>,
    technologies: BTreeMap<String, BTreeMap<String, TechnologySpec>>,
    equipments: BTreeMap<String, EquipmentSpec>,
    officers: BTreeMap<String, SideModifierSpec>,
    blueprints: BTreeMap<String, SideModifierSpec>,
    energy_tower_skills: BTreeMap<String, SideModifierSpec>,
    economy: EconomyCatalog,
}

#[derive(Serialize)]
struct CombatConstants {
    tick_rate: u32,
    max_fight_ticks: u64,
    super_deployment: SuperDeploymentConstants,
    reactor_score_rates: ReactorScoreRates,
    ground_fire: GroundFireConstants,
    experience: ExperienceConstants,
}

#[derive(Serialize)]
struct SuperDeploymentConstants {
    travel_time: f64,
    life_rate: f64,
}

#[derive(Serialize)]
struct ReactorScoreRates {
    summon: f64,
    rebirth: f64,
    team_changed: f64,
}

#[derive(Serialize)]
struct GroundFireConstants {
    damage: i64,
    interval: f64,
}

#[derive(Serialize)]
struct ExperienceConstants {
    assist_exp_range: f64,
    assist_kill_exp_rate: f64,
}

#[derive(Serialize)]
struct FootprintSpec {
    width: i64,
    depth: i64,
}

impl From<(i64, i64)> for FootprintSpec {
    fn from((width, depth): (i64, i64)) -> Self {
        Self { width, depth }
    }
}

#[derive(Serialize)]
struct TowerPositionSpec {
    name: &'static str,
    index: i32,
    position: Position,
}

#[derive(Serialize)]
struct UnitSpec {
    deployable: bool,
    domain: UnitDomain,
    size_class: UnitSize,
    #[serde(skip_serializing_if = "Option::is_none")]
    footprint: Option<FootprintSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slot_size: Option<i64>,
    members: u32,
    max_life: i64,
    collision_radius: f64,
    rvo: RvoProfileSpec,
    move_speed: f64,
    rotate_speed: f64,
    has_body: bool,
    independent_aim: bool,
    reactor_score: Vec<i32>,
    upgrade_exp: Vec<i64>,
    loot_exp: Vec<i64>,
    attack: AttackSpec,
    #[serde(skip_serializing_if = "UnitTraitsSpec::is_empty")]
    traits: UnitTraitsSpec,
}

#[derive(Serialize)]
struct RvoProfileSpec {
    outer_radius: f64,
    inner_radius: f64,
    size: RvoSize,
    collider_priority: i32,
    priority: f64,
}

#[derive(Default, Serialize)]
struct UnitTraitsSpec {
    #[serde(skip_serializing_if = "is_false")]
    free_move: bool,
    #[serde(skip_serializing_if = "is_false")]
    mech_search: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    underground: Option<UndergroundTraitSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    explosion: Option<UnitExplosionSpec>,
}

impl UnitTraitsSpec {
    const fn is_empty(&self) -> bool {
        !self.free_move
            && !self.mech_search
            && self.underground.is_none()
            && self.explosion.is_none()
    }
}

#[derive(Serialize)]
struct UndergroundTraitSpec {
    enter: f64,
    exit: f64,
    exit_keep: f64,
    attack_range: f64,
}

#[derive(Serialize)]
struct UnitExplosionSpec {
    damage: ExplosionDamage,
    damage_multiplier: f64,
    friendly_fire: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    dead_fire: Option<DeadFireSpec>,
}

#[derive(Serialize)]
struct DeadFireSpec {
    life_time: f64,
    radius: f64,
}

#[derive(Serialize)]
struct AttackTargetsSpec {
    ground: bool,
    air: bool,
}

#[derive(Serialize)]
struct DiffusionSpec {
    interval: f64,
    speed: f64,
}

#[derive(Serialize)]
struct SideArmSpec {
    search_range: f64,
    fire_delay: f64,
}

#[derive(Serialize)]
struct MagazineSpec {
    capacity: u32,
    reload: f64,
}

#[derive(Serialize)]
#[allow(clippy::struct_excessive_bools)]
struct AttackSpec {
    base_damage: i64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    min_range: f64,
    range: f64,
    attack_half_angle: f64,
    targets: AttackTargetsSpec,
    interval: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    interval_offset: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    prepare: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    attack_point: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    backswing: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    cooling: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    initial_cooldown: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    splash_radius: f64,
    #[serde(skip_serializing_if = "is_false")]
    melee: bool,
    #[serde(skip_serializing_if = "is_false")]
    crosses_shields: bool,
    #[serde(skip_serializing_if = "is_zero_f64")]
    extra_shield_range: f64,
    #[serde(skip_serializing_if = "is_false")]
    lock_target: bool,
    #[serde(skip_serializing_if = "is_false")]
    quick_switch_target: bool,
    #[serde(skip_serializing_if = "is_false")]
    default_rotation_search: bool,
    #[serde(skip_serializing_if = "is_false")]
    fire_damage: bool,
    #[serde(skip_serializing_if = "is_false")]
    self_splash: bool,
    #[serde(skip_serializing_if = "is_zero_i32")]
    projectile_strength: i32,
    weapons: WeaponTopologySpec,
    #[serde(skip_serializing_if = "Option::is_none")]
    diffusion: Option<DiffusionSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    side_arm: Option<SideArmSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    magazine: Option<MagazineSpec>,
    path: AttackPathSpec,
}

#[derive(Serialize)]
struct WeaponTopologySpec {
    mode: WeaponMode,
    weapon_count: usize,
    per_skill: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    fusillade: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    allow_same_target: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation_speed: Option<f64>,
    #[serde(skip_serializing_if = "is_false")]
    fixed_to_body: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    arcs: Option<Vec<WeaponArc>>,
    #[serde(skip_serializing_if = "is_default_mount")]
    mount: WeaponMount,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AttackPathSpec {
    Projectile {
        count: u32,
        speed: f64,
        #[serde(skip_serializing_if = "is_zero_f64")]
        release_interval: f64,
        interceptible: bool,
        #[serde(skip_serializing_if = "is_zero_f64")]
        target_offset_radius: f64,
        #[serde(skip_serializing_if = "is_false")]
        evenly_allocate_targets: bool,
        #[serde(skip_serializing_if = "is_zero_f64")]
        extra_search_range: f64,
        #[serde(skip_serializing_if = "is_zero_f64")]
        pre_flight_height: f64,
        #[serde(skip_serializing_if = "is_false")]
        simulated_motion: bool,
        #[serde(skip_serializing_if = "is_zero_i64")]
        max_life: i64,
    },
    Direct,
    Suicide,
    Support,
    Around {
        select_radius: f64,
        target_count: u32,
    },
    Laser {
        damage_multipliers: Vec<f64>,
    },
    ControlBeam {
        warmup_attack_count: u32,
        warmup_damage_multiplier: f64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        keeps_buffs: Vec<u32>,
    },
    Sweep {
        perpendicular: bool,
        length: u32,
        width: u32,
        sweeps: u32,
        damage_times: u32,
        damage_interval: f64,
        damage_delay: f64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        hit_caps: Vec<SweepHitCap>,
    },
}

#[derive(Serialize)]
struct TowerSpec {
    base_life: i64,
    exp: i64,
    radius: f64,
    footprint: FootprintSpec,
    positions: Vec<TowerPositionSpec>,
    levels: Vec<TowerLevelSpec>,
    destroyed_buff: TowerDestroyedBuffSpec,
}

#[derive(Serialize)]
struct TowerLevelSpec {
    level: u8,
    max_life: i64,
    destroyed_buff_id: u32,
    destroyed_buff_duration: u32,
}

#[derive(Serialize)]
#[allow(clippy::struct_field_names)]
struct TowerDestroyedBuffSpec {
    divide: i32,
    additive: bool,
    move_speed_rate: f64,
    damage_rate: f64,
    amplify_damage_rate: f64,
}

#[derive(Serialize)]
struct ConstructionSpec {
    count: i32,
    max_life: i32,
    exp: i32,
    collision_radius: f64,
    footprint: FootprintSpec,
    searchable: bool,
    affected_by_tower_buff: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotate_speed: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attack: Option<AttackSpec>,
}

#[derive(Serialize)]
#[serde(tag = "category", rename_all = "snake_case")]
enum ContraptionSpec {
    Shield {
        energy: i64,
        radius: f64,
    },
    Missile {
        damage: i32,
        max_life: i32,
        trigger_range: f64,
        splash_radius: f64,
        speed: f64,
        interceptible: bool,
        can_attack_construction: bool,
        buff: MissileBuffSpec,
    },
    Interceptor {
        max_life: i32,
        exp: i32,
        footprint: FootprintSpec,
        path_radius: i32,
        attack: i32,
        range_min: f64,
        range_max: f64,
        prepare_time: f64,
        interval: f64,
        cooling_time: f64,
        rise_interval: f64,
        decline: f64,
        lower_limit: f64,
        rise: f64,
        judgment_probability: f64,
    },
}

#[derive(Serialize)]
struct MissileBuffSpec {
    id: u32,
    duration: f64,
    move_speed_rate: f64,
    can_affect_construction: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum SkillShapeSpec {
    Point,
    Line,
    RandomCircle,
}

fn skill_shape(effect_range_type: i32, skill_id: i32, name: &str) -> Result<SkillShapeSpec> {
    match effect_range_type {
        0 => Ok(SkillShapeSpec::Point),
        1 => Ok(SkillShapeSpec::Line),
        2 => Ok(SkillShapeSpec::RandomCircle),
        other => Err(Error::new(format!(
            "battle skill {skill_id} ({name}) has unsupported effect_range_type {other}"
        ))),
    }
}

#[derive(Serialize)]
#[serde(tag = "category", rename_all = "snake_case")]
enum BattleSkillSpec {
    Damage {
        shape: SkillShapeSpec,
        radius: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        effect_range: Option<f64>,
        sub_effect_count: u32,
        lands_tick: u64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        landing_ticks: Vec<u64>,
        sub_effect_damage: i64,
        crosses_shields: bool,
        direct_hit: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        buff: Option<SkillBuffSpec>,
    },
    Buff {
        shape: SkillShapeSpec,
        radius: f64,
        sub_effect_count: u32,
        lands_tick: u64,
        sub_effect_damage: i32,
        energy_shield_damage: i64,
        crosses_shields: bool,
        harmful: bool,
        buff: SkillBuffSpec,
    },
    Terrain {
        terrain_kind: TerrainKind,
        shape: SkillShapeSpec,
        radius: f64,
        sub_effect_count: u32,
        lands_tick: u64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        landing_ticks: Vec<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        grid_size: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        grid_template: Option<Vec<u32>>,
        rounds: i32,
        #[serde(skip_serializing_if = "Option::is_none")]
        life_time: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        fire_life_time: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        attack_range_rate: Option<f64>,
        crosses_shields: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        buff: Option<SkillBuffSpec>,
    },
    Summon {
        summon_unit: String,
        max_count: u32,
        create_count_per_time: u32,
        create_interval: f64,
        lands_tick: u64,
        entry_tick: u64,
        entry_delay: f64,
        appear_duration: f64,
        spawn_radius: f64,
        has_drop_crush: bool,
    },
    Shield {
        energy: i64,
        radius: f64,
        start_time: f64,
        move_time: f64,
        lands_tick: u64,
        lands_delay: f64,
    },
    Waypoint {
        radius: f64,
    },
}

#[derive(Serialize)]
#[allow(clippy::struct_excessive_bools)]
struct SkillBuffSpec {
    id: u32,
    duration: f64,
    debuff: bool,
    invincible: bool,
    disable_technology: bool,
    can_affect_construction: bool,
    can_affect_tower: bool,
    #[serde(skip_serializing_if = "is_zero_f64")]
    move_speed_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    amplify_damage_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    life_change_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    step_time: f64,
}

#[derive(Clone, Default, PartialEq, Serialize)]
struct StatModifiersSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    life_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    damage_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    damage_reduce_rate_base: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    damage_rate_by_kill_count: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attack_interval_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attack_interval_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attack_range_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attack_range_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_attack_range_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    splash_range_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    projectile_speed_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    projectile_life_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    projectile_count_value: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    projectile_duration_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    projectile_random_range_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    air_range_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ground_range_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    air_target_score_offset: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ground_target_score_offset: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    air_damage_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ground_damage_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    air_attack_value: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ground_attack_value: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_damage_reduce_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ground_fire_range: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ground_fire_life_time: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reduce_damage_value: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    amplify_damage_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exp_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    energy_shield_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    missile_damage_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    super_deployment_time_rate: Option<f64>,
}

impl StatModifiersSpec {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Serialize)]
struct TechnologySpec {
    #[serde(skip_serializing_if = "StatModifiersSpec::is_empty")]
    stat_modifiers: StatModifiersSpec,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stat_modifiers_by_level: Vec<StatModifiersSpec>,
    #[serde(skip_serializing_if = "is_false")]
    ignores_emp: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mechanics: Vec<MechanicSpec>,
}

#[derive(Serialize)]
struct EquipmentSpec {
    targets: TargetsSpec,
    reaches_extra_skills: bool,
    #[serde(skip_serializing_if = "StatModifiersSpec::is_empty")]
    stat_modifiers: StatModifiersSpec,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mechanics: Vec<MechanicSpec>,
}

#[derive(Serialize)]
struct SideModifierSpec {
    targets: TargetsSpec,
    stat_modifiers: StatModifiersSpec,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TargetsSpec {
    Every,
    Air,
    Ground,
    Melee,
    Ranged,
    Size { size: UnitSize },
    Units { units: Vec<String> },
    AllOf { all_of: Vec<TargetsSpec> },
    Contraption { contraption: &'static str },
    SuperDeployment,
}

#[derive(Serialize)]
#[serde(tag = "tag", rename_all = "snake_case")]
enum MechanicSpec {
    EnergyShield {
        life_rate: f64,
    },
    Barrier {
        radius: Vec<f64>,
        energy: Vec<i64>,
    },
    ArmorReduction {
        reduce_damage_by_level: Vec<i64>,
    },
    Lifesteal {
        multiplier: f64,
        main_skill: bool,
        extra_skill: bool,
    },
    AutoRecovery {
        start_time: f64,
        duration: f64,
        life_rate: f64,
        state: &'static str,
    },
    Buff {
        buff: ModifierBuffSpec,
    },
    DebuffImmunity {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        ignored_buffs: Vec<u32>,
        #[serde(skip_serializing_if = "is_false")]
        ignores_control_beam: bool,
        #[serde(skip_serializing_if = "is_false")]
        ignores_speed_rate: bool,
    },
    ImportantUnit,
    ExtraWeapon {
        use_main_skill_range: bool,
        #[serde(skip_serializing_if = "is_false")]
        ignore_equipment: bool,
        #[serde(skip_serializing_if = "is_false")]
        loading_type: bool,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        damage_by_level: Vec<i64>,
        #[serde(skip_serializing_if = "is_zero_f64")]
        damage_rate: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        shield_damage: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        fire_life_time: Option<Vec<f64>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        oil_fire_life_time: Option<Vec<f64>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        fog_attack_range_rate: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        buff: Option<ExtraWeaponBuffSpec>,
        #[serde(skip_serializing_if = "Option::is_none")]
        production: Option<ExtraWeaponProductionSpec>,
        #[serde(skip_serializing_if = "Option::is_none")]
        preemptive_life_below: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        preemptive_buff: Option<ExtraWeaponBuffSpec>,
        #[serde(skip_serializing_if = "Option::is_none")]
        preemptive_ammo_empty_transition: Option<f64>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        preemptive_incompatible_techs: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rocket_punch_life_conditions: Option<Vec<f64>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rocket_punch_triggers: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        explosion: Option<UnitExplosionSpec>,
        attack: AttackSpec,
    },
    SummonProduction {
        trigger: &'static str,
        unit: String,
        max_batch: u32,
        max_alive: u32,
        per_time: u32,
        interval: f64,
        appear_duration: f64,
        parent_level: bool,
        arrival: &'static str,
        #[serde(skip_serializing_if = "StatModifiersSpec::is_empty")]
        spawn_stat_modifiers: StatModifiersSpec,
    },
    SummonOnDeath {
        unit: String,
        counts_by_level: Vec<u32>,
        parent_level: bool,
    },
    Rebirth {
        cost_seconds: i64,
        count: i64,
        rebirthing_duration: f64,
        follows_ally: bool,
    },
    DeadExplosion {
        damage: ExplosionDamage,
        multiplier_by_level: Vec<f64>,
        range_by_level: Vec<f64>,
        hits_allies: bool,
    },
    DeadAcid {
        radius: f64,
        rounds: i32,
        buff: SkillBuffSpec,
    },
    KillExplosion {
        damage_by_level: Vec<i64>,
        range: f64,
        chains: bool,
        hits_allies: bool,
        buffed: bool,
    },
    WreckageRecovery {
        window_seconds: f64,
        distance_by_level: Vec<i64>,
        main_skill: bool,
        extra_skill: bool,
    },
    AreaRepair {
        life_by_level: Vec<i64>,
        max_life_rate: f64,
        interval: f64,
        range: f64,
        enemies: bool,
        air: bool,
    },
    InterceptMissile {
        weapons: u32,
        preemptive: bool,
        attack: i64,
        range_min: f64,
        range_max: f64,
        prepare_time: f64,
        interval: f64,
        cooling_time: f64,
        rise_interval: f64,
        decline: f64,
        lower_limit: f64,
        rise: f64,
        probability: f64,
    },
    SecondaryDamage {
        damage: i64,
        splash_radius: f64,
        hits_main_target: bool,
        buffed: bool,
    },
    FireIntensify {
        range_by_level: Vec<f64>,
        life_time_by_level: Vec<f64>,
    },
    AirAttackToggle {
        extra_skills: bool,
    },
    TargetDomainBias,
    TargetLifePriority,
    InverseLockTarget,
    SweepIntensify {
        width_value: i32,
        length_value: i32,
        perpendicular: bool,
        reverse: bool,
        fixed_direction: bool,
    },
    MechGroup {
        purpose: &'static str,
        share_distance_by_level: Vec<f64>,
        #[serde(skip_serializing_if = "is_zero_f64")]
        damage_rate: f64,
        #[serde(skip_serializing_if = "is_zero_i32")]
        max_count: i32,
    },
    ReactiveArmor {
        damage_reduce_rate: f64,
        hit_count: i32,
    },
    SiegeMode {
        stat_modifiers: StatModifiersSpec,
        duration: f64,
        animation_delay: f64,
    },
    Burrow {
        amplify_damage_rate_by_level: Vec<f64>,
        relieve_distance_by_level: Vec<f64>,
    },
    MoveAbilityAttack {
        exit_time_rate: f64,
        trigger_count: i32,
        damage_rate: f64,
        splash_range: f64,
    },
    MoveAbilityTerrain {
        kind: &'static str,
        range: f64,
        life_time: f64,
        attack_range_rate: f64,
        remote_damage_rate: f64,
    },
    LooseFormation {
        move_radius: f64,
        near_target_threshold: f64,
    },
    ClearTerrain {
        radius: i32,
        kinds: Vec<TerrainKind>,
    },
    DomainSwitch {
        landing_duration: f64,
        extra_skills: bool,
    },
    AdditionalDamage {
        reduce_life_rate: f64,
        extra_skills: bool,
    },
    ControlBeamRecovery {
        rate_by_level: Vec<f64>,
        extra_skills: bool,
    },
    ChainLightning {
        select_range: f64,
        preferred_range: f64,
        delay: f64,
        count: u32,
        damage_rate: f64,
    },
    Stealth {
        trigger_life_rate: f64,
        duration: f64,
    },
    Cloak {
        enter_delay: f64,
        exit_delay: f64,
    },
    SpawnShield {
        radius_by_level: Vec<f64>,
        energy_by_level: Vec<i64>,
        attacks: u32,
        increment: u32,
        max_triggers: u32,
    },
    ExecuteThreshold {
        life_by_level: Vec<i64>,
        ignores_shield: bool,
    },
    MeleeMode {
        ammo: u32,
        extra_ammo: u32,
        life_rate: f64,
        damage_rate: f64,
        #[serde(skip_serializing_if = "is_zero_f64")]
        weapon_damage_rate: f64,
        speed_value: i64,
        recovers_life: bool,
        recovery_ignores_disable: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        transition: Option<f64>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        incompatible_techs: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        melee_attack: Option<AttackSpec>,
    },
}

#[derive(Serialize)]
#[allow(clippy::struct_excessive_bools)]
struct ModifierBuffSpec {
    id: u32,
    trigger: &'static str,
    probability: f64,
    duration: f64,
    debuff: bool,
    invincible: bool,
    disable_technology: bool,
    disable_recover: bool,
    #[serde(skip_serializing_if = "is_zero_f64")]
    amplify_damage_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    damage_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    speed_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    attack_range_rate: f64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    attack_range_value: i64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    max_life_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    life_change_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    step_time: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    delay: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interval: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reach: Option<ModifierBuffReachSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stacking: Option<BuffStackingSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dead_summon_unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    range_item: Option<ModifierBuffRangeItemSpec>,
}

#[derive(Serialize)]
struct ModifierBuffReachSpec {
    range: f64,
    domains: AttackTargetsSpec,
    #[serde(skip_serializing_if = "is_false")]
    itself: bool,
    #[serde(skip_serializing_if = "is_false")]
    own_others: bool,
    #[serde(skip_serializing_if = "is_false")]
    opponents: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    melee_only: Option<bool>,
}

#[derive(Serialize)]
struct BuffStackingSpec {
    max: u32,
    condition: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    distance_step: Option<f64>,
    resets_on_main_hit: bool,
}

#[derive(Serialize)]
struct ModifierBuffRangeItemSpec {
    kind: TerrainKind,
    radius: f64,
    rounds: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    life_time: Option<f64>,
}

#[derive(Serialize)]
struct ExtraWeaponProductionSpec {
    unit: String,
    parent_level: bool,
    max_batch: u32,
    max_alive: u32,
    per_time: u32,
    interval: f64,
    appear_duration: f64,
}

#[derive(Serialize)]
#[allow(clippy::struct_excessive_bools)]
struct ExtraWeaponBuffSpec {
    id: u32,
    duration: f64,
    step_time: f64,
    debuff: bool,
    invincible: bool,
    disable_technology: bool,
    #[serde(skip_serializing_if = "is_zero_i64")]
    move_speed_value: i64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    move_speed_rate: f64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    amplify_damage_rate: f64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    attack_range_value: i64,
    #[serde(skip_serializing_if = "is_zero_f64")]
    current_life_rate: f64,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_default_mount(m: &WeaponMount) -> bool {
    matches!(m, WeaponMount::Default)
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(v: &bool) -> bool {
    !*v
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

#[allow(
    clippy::cast_precision_loss,
    reason = "catalog values are small bounded integers or scaled rates"
)]
fn round4(val: f64) -> f64 {
    let rounded = (val * 10_000.0).round() / 10_000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "millimetre deltas fit comfortably inside exact f64 precision"
)]
fn mm_to_metres(mm: i64) -> f64 {
    round4(mm as f64 / 1_000.0)
}

#[allow(
    clippy::cast_precision_loss,
    reason = "tick counts are small integers compared to 2^53"
)]
fn ticks_to_seconds(ticks: u32) -> f64 {
    round4(f64::from(ticks) / f64::from(LOGIC_TICK_RATE))
}

fn ticks_opt_to_seconds(ticks: Option<i32>) -> Option<f64> {
    ticks.map(|t| {
        #[allow(clippy::cast_precision_loss)]
        round4(f64::from(t) / f64::from(LOGIC_TICK_RATE))
    })
}

fn unit_name_from_type_id(units: &UnitConfigs, unit_type_id: u32) -> Result<String> {
    if let Some(cfg) = units.by_type_id(unit_type_id) {
        return Ok(cfg.type_name.clone());
    }
    if let Ok(id_i32) = i32::try_from(unit_type_id)
        && let Some((name, _)) = unit_type_from_id(id_i32)
    {
        return Ok(name.to_owned());
    }
    Err(Error::new(format!(
        "catalog cannot resolve unit type id {unit_type_id}"
    )))
}

fn build_catalog(catalog: &SimulationCatalog) -> Result<CombatCatalog> {
    let sim = &catalog.config;
    let doc = &catalog.document;
    let exp_table = &catalog.experience;
    let constructions_table = &catalog.constructions;
    let contraptions_table = &catalog.contraptions;
    let skills_table = &catalog.commander_skills;
    let tech_table = &catalog.technologies;
    let eq_table = &catalog.equipment;
    let officer_table = &catalog.officers;
    let tower_skill_table = &catalog.energy_tower;

    let constants = build_constants(doc, catalog.super_deployment, exp_table, skills_table);
    let units = build_units(doc, &sim.units, exp_table)?;
    let tower = build_tower(sim)?;
    let constructions = build_constructions(constructions_table)?;
    let contraptions = build_contraptions(contraptions_table)?;
    let battle_skills = build_battle_skills(&sim.units, skills_table)?;
    let technologies = build_technologies(&sim.units, tech_table)?;
    let equipments = build_equipments(&sim.units, eq_table)?;
    let (officers, blueprints) = build_officers_and_blueprints(doc, officer_table)?;
    let energy_tower_skills = build_energy_tower_skills(tower_skill_table)?;
    let economy = economy_catalog_with(doc).map_err(Error::new)?;

    Ok(CombatCatalog {
        version: mechcore_document::version().to_owned(),
        build: sim.game_build.clone(),
        constants,
        units,
        tower,
        constructions,
        contraptions,
        battle_skills,
        technologies,
        equipments,
        officers,
        blueprints,
        energy_tower_skills,
        economy,
    })
}

fn build_constants(
    doc: &CompiledCatalog,
    (travel_time, life_rate_q32): (i64, i64),
    exp_table: &ExperienceTable,
    skills: &CommanderSkillEffects,
) -> CombatConstants {
    let (support_q32, rebirth_q32, team_changed_q32) = doc.reactor_score_rates();
    let gf = skills.ground_fire();
    #[allow(clippy::cast_precision_loss)]
    let super_travel = travel_time as f64;
    #[allow(clippy::cast_precision_loss)]
    let assist_range = exp_table.assist_exp_range() as f64;
    CombatConstants {
        tick_rate: LOGIC_TICK_RATE,
        max_fight_ticks: MAX_FIGHT_TICKS,
        super_deployment: SuperDeploymentConstants {
            travel_time: super_travel,
            life_rate: q32_to_f64_rounded(life_rate_q32),
        },
        reactor_score_rates: ReactorScoreRates {
            summon: q32_to_f64_rounded(support_q32),
            rebirth: q32_to_f64_rounded(rebirth_q32),
            team_changed: q32_to_f64_rounded(team_changed_q32),
        },
        ground_fire: GroundFireConstants {
            damage: gf.damage,
            interval: q32_to_f64_rounded(gf.interval),
        },
        experience: ExperienceConstants {
            assist_exp_range: assist_range,
            assist_kill_exp_rate: q32_to_f64_rounded(exp_table.assist_kill_exp_rate()),
        },
    }
}

fn build_units(
    doc: &CompiledCatalog,
    units_cfg: &UnitConfigs,
    exp_table: &ExperienceTable,
) -> Result<BTreeMap<String, UnitSpec>> {
    let mut units = BTreeMap::new();
    for cfg in units_cfg.iter() {
        let footprint = i32::try_from(cfg.unit_type_id)
            .ok()
            .and_then(|id| doc.unit_type_from_id(id))
            .map(|(_, size)| FootprintSpec::from(size));
        let deployable = footprint.is_some();
        let slot_size = if deployable {
            Some(cfg.formation_slot_size_meters()?)
        } else {
            None
        };
        let reactor_score = doc
            .reactor_scores(cfg.unit_type_id)
            .ok_or_else(|| {
                Error::new(format!(
                    "unit {} ({}) missing reactor_damage row",
                    cfg.type_name, cfg.unit_type_id
                ))
            })?
            .to_vec();
        let (upgrade_exp, loot_exp) = exp_table
            .unit_row(&cfg.type_name)
            .ok_or_else(|| Error::new(format!("unit {} missing experience row", cfg.type_name)))?;
        let traits = UnitTraitsSpec {
            free_move: cfg.free_move,
            mech_search: cfg.mech_search,
            underground: cfg.underground.map(|u| UndergroundTraitSpec {
                enter: u.enter,
                exit: u.exit,
                exit_keep: u.exit_keep,
                attack_range: u.attack_range,
            }),
            explosion: cfg.explosion.as_ref().map(|e| UnitExplosionSpec {
                damage: e.damage,
                damage_multiplier: round4(e.damage_multiplier),
                friendly_fire: e.friendly_fire,
                dead_fire: e.dead_fire.map(|df| DeadFireSpec {
                    life_time: df.life_time,
                    radius: df.radius,
                }),
            }),
        };
        units.insert(
            cfg.type_name.clone(),
            UnitSpec {
                deployable,
                domain: cfg.domain,
                size_class: cfg.size,
                footprint,
                slot_size,
                members: cfg.formation.members,
                max_life: cfg.max_life,
                collision_radius: round4(cfg.collision_radius),
                rvo: RvoProfileSpec {
                    outer_radius: round4(cfg.rvo.outer_radius),
                    inner_radius: round4(cfg.rvo.inner_radius),
                    size: cfg.rvo.size,
                    collider_priority: cfg.rvo.collider_priority,
                    priority: round4(cfg.rvo.priority),
                },
                move_speed: round4(cfg.move_speed),
                rotate_speed: round4(cfg.rotate_speed),
                has_body: cfg.has_body,
                independent_aim: cfg.independent_aim.unwrap_or(false),
                reactor_score,
                upgrade_exp: upgrade_exp.to_vec(),
                loot_exp: loot_exp.to_vec(),
                attack: build_attack_spec(&cfg.attack),
                traits,
            },
        );
    }
    Ok(units)
}

fn build_attack_spec(atk: &AttackConfig) -> AttackSpec {
    AttackSpec {
        base_damage: atk.base_damage,
        min_range: round4(atk.min_range),
        range: round4(atk.range),
        attack_half_angle: round4(atk.attack_half_angle),
        targets: AttackTargetsSpec {
            ground: atk.targets.ground,
            air: atk.targets.air,
        },
        interval: round4(atk.timing.interval),
        interval_offset: round4(atk.timing.interval_offset),
        prepare: round4(atk.timing.prepare),
        attack_point: round4(atk.timing.attack_point),
        backswing: round4(atk.timing.backswing),
        cooling: round4(atk.timing.cooling),
        initial_cooldown: round4(atk.timing.initial_cooldown),
        splash_radius: round4(atk.splash_radius),
        melee: atk.melee,
        crosses_shields: atk.crosses_shields,
        extra_shield_range: round4(atk.extra_shield_range),
        lock_target: atk.lock_target,
        quick_switch_target: atk.quick_switch_target,
        default_rotation_search: atk.default_rotation_search,
        fire_damage: atk.fire_damage,
        self_splash: atk.self_splash,
        projectile_strength: atk.projectile_strength,
        weapons: WeaponTopologySpec {
            mode: atk.weapons.mode,
            weapon_count: atk.weapons.indices.len(),
            per_skill: atk.weapons.per_skill,
            fusillade: atk.weapons.fusillade,
            allow_same_target: atk.weapons.allow_same_target,
            rotation_speed: atk.weapons.rotation_speed.map(round4),
            fixed_to_body: atk.weapons.fixed_to_body,
            arcs: atk.weapons.arcs.clone(),
            mount: atk.weapons.mount,
        },
        diffusion: atk.diffusion.map(|d| DiffusionSpec {
            interval: round4(d.interval),
            speed: round4(d.speed),
        }),
        side_arm: atk.side_arm.map(|s| SideArmSpec {
            search_range: round4(s.search_range),
            fire_delay: round4(s.fire_delay),
        }),
        magazine: atk.magazine.map(|m| MagazineSpec {
            capacity: m.capacity,
            reload: round4(m.reload),
        }),
        path: build_attack_path_spec(&atk.path),
    }
}

fn build_attack_path_spec(path: &AttackPath) -> AttackPathSpec {
    match path {
        AttackPath::Projectile {
            count,
            release_interval,
            speed,
            target_offset_radius,
            evenly_allocate_targets,
            extra_search_range,
            pre_flight_height,
            simulated_motion,
            interceptible,
            max_life,
        } => AttackPathSpec::Projectile {
            count: *count,
            speed: round4(*speed),
            release_interval: round4(*release_interval),
            interceptible: *interceptible,
            target_offset_radius: round4(*target_offset_radius),
            evenly_allocate_targets: *evenly_allocate_targets,
            extra_search_range: round4(*extra_search_range),
            pre_flight_height: round4(*pre_flight_height),
            simulated_motion: *simulated_motion,
            max_life: *max_life,
        },
        AttackPath::Direct => AttackPathSpec::Direct,
        AttackPath::Suicide => AttackPathSpec::Suicide,
        AttackPath::Support => AttackPathSpec::Support,
        AttackPath::Around {
            select_radius,
            target_count,
        } => AttackPathSpec::Around {
            select_radius: round4(*select_radius),
            target_count: *target_count,
        },
        AttackPath::Laser { damage_multipliers } => AttackPathSpec::Laser {
            damage_multipliers: damage_multipliers.iter().map(|&m| round4(m)).collect(),
        },
        AttackPath::ControlBeam {
            warmup_attack_count,
            warmup_damage_multiplier,
            keeps_buffs,
        } => AttackPathSpec::ControlBeam {
            warmup_attack_count: *warmup_attack_count,
            warmup_damage_multiplier: round4(*warmup_damage_multiplier),
            keeps_buffs: keeps_buffs.clone(),
        },
        AttackPath::Sweep {
            perpendicular,
            length,
            width,
            sweeps,
            damage_times,
            damage_interval,
            damage_delay,
            hit_caps,
        } => AttackPathSpec::Sweep {
            perpendicular: *perpendicular,
            length: *length,
            width: *width,
            sweeps: *sweeps,
            damage_times: *damage_times,
            damage_interval: round4(*damage_interval),
            damage_delay: round4(*damage_delay),
            hit_caps: hit_caps
                .iter()
                .map(|c| SweepHitCap {
                    radius: round4(c.radius),
                    hits: c.hits,
                })
                .collect(),
        },
    }
}

fn build_tower(sim: &SimulationConfig) -> Result<TowerSpec> {
    let first = sim
        .towers
        .buildings
        .first()
        .ok_or_else(|| Error::new("tower config has no buildings"))?;
    let base_life = first.life;
    let exp = first.exp;
    let radius = round4(first.radius);
    let mut cumulative = base_life;
    let mut levels = Vec::with_capacity(sim.towers.levels.len());
    for row in &sim.towers.levels {
        cumulative = cumulative.saturating_add(row.life);
        levels.push(TowerLevelSpec {
            level: row.level,
            max_life: cumulative,
            destroyed_buff_id: row.buff,
            destroyed_buff_duration: row.duration,
        });
    }
    Ok(TowerSpec {
        base_life,
        exp,
        radius,
        footprint: FootprintSpec::from(tower_footprint()),
        positions: tower_local_positions()
            .into_iter()
            .map(|(name, index, position)| TowerPositionSpec {
                name,
                index,
                position,
            })
            .collect(),
        levels,
        destroyed_buff: TowerDestroyedBuffSpec {
            divide: sim.towers.destroyed_buff.buff_divide,
            additive: sim.towers.destroyed_buff.additive,
            move_speed_rate: q32_to_f64_rounded(sim.towers.destroyed_buff.move_speed_rate),
            damage_rate: q32_to_f64_rounded(sim.towers.destroyed_buff.damage_rate),
            amplify_damage_rate: q32_to_f64_rounded(sim.towers.destroyed_buff.amplify_damage_rate),
        },
    })
}

fn build_constructions(table: &Constructions) -> Result<BTreeMap<String, ConstructionSpec>> {
    let mut map = BTreeMap::new();
    for entry in table.catalog_entries()? {
        let rotate_speed = entry.attack.as_ref().map(|_| entry.rotate_speed);
        let attack = entry.attack.as_ref().map(build_attack_spec);
        let footprint = construction_footprint(&entry.layout_name)
            .ok_or_else(|| {
                Error::new(format!(
                    "construction {} missing footprint",
                    entry.layout_name
                ))
            })?
            .into();
        map.insert(
            entry.layout_name,
            ConstructionSpec {
                count: entry.count,
                max_life: entry.max_life,
                exp: entry.exp,
                collision_radius: q32_to_f64_rounded(entry.radius_raw_q32),
                footprint,
                searchable: entry.searchable,
                affected_by_tower_buff: entry.tower_buff,
                rotate_speed,
                attack,
            },
        );
    }
    Ok(map)
}

fn build_contraptions(table: &Contraptions) -> Result<BTreeMap<String, ContraptionSpec>> {
    let mut map = BTreeMap::new();
    for row in table.shields() {
        map.insert(
            row.layout_name.clone(),
            ContraptionSpec::Shield {
                energy: row.energy,
                radius: q32_to_f64_rounded(row.radius),
            },
        );
    }
    for row in table.missiles() {
        map.insert(
            row.layout_name.clone(),
            ContraptionSpec::Missile {
                damage: row.damage,
                max_life: row.max_life,
                trigger_range: q32_to_f64_rounded(row.trigger_range),
                splash_radius: q32_to_f64_rounded(row.splash_radius),
                speed: q32_to_f64_rounded(row.speed),
                interceptible: row.interceptible,
                can_attack_construction: row.can_attack_construction,
                buff: MissileBuffSpec {
                    id: row.buff.id,
                    duration: q32_to_f64_rounded(row.buff.duration),
                    move_speed_rate: q32_to_f64_rounded(row.buff.move_speed_rate),
                    can_affect_construction: row.buff.can_affect_construction,
                },
            },
        );
    }
    for row in table.interceptors() {
        let footprint = contraption_footprint(&row.layout_name)
            .ok_or_else(|| {
                Error::new(format!("contraption {} missing footprint", row.layout_name))
            })?
            .into();
        map.insert(
            row.layout_name.clone(),
            ContraptionSpec::Interceptor {
                max_life: row.max_life,
                exp: row.exp,
                footprint,
                path_radius: row.path_radius,
                attack: row.attack,
                range_min: q32_to_f64_rounded(row.range_min),
                range_max: q32_to_f64_rounded(row.range_max),
                prepare_time: q32_to_f64_rounded(row.prepare_time),
                interval: q32_to_f64_rounded(row.interval),
                cooling_time: q32_to_f64_rounded(row.cooling_time),
                rise_interval: q32_to_f64_rounded(row.rise_interval),
                decline: q32_to_f64_rounded(row.decline),
                lower_limit: q32_to_f64_rounded(row.lower_limit),
                rise: q32_to_f64_rounded(row.rise),
                judgment_probability: q32_to_f64_rounded(row.judgment_probability),
            },
        );
    }
    Ok(map)
}

fn buff_row_to_spec(row: &BuffRow) -> SkillBuffSpec {
    SkillBuffSpec {
        id: row.id,
        duration: q32_to_f64_rounded(row.duration),
        debuff: row.debuff,
        invincible: row.invincible,
        disable_technology: row.disable_technology,
        can_affect_construction: row.can_affect_construction,
        can_affect_tower: row.can_affect_tower,
        move_speed_rate: q32_to_f64_rounded(row.move_speed_rate),
        amplify_damage_rate: q32_to_f64_rounded(row.amplify_damage_rate),
        life_change_rate: q32_to_f64_rounded(row.life_change_rate),
        step_time: q32_to_f64_rounded(row.step_time),
    }
}

fn support_skill_to_spec(units: &UnitConfigs, row: &SupportSkillRow) -> Result<BattleSkillSpec> {
    let summon_unit = unit_name_from_type_id(units, row.unit_type_id)?;
    let lands_tick = skill_lands_on(
        row.start_time,
        row.sub_effect_move_time,
        row.sub_effect_move_speed,
    )
    .map_err(Error::new)?;
    let entry_tick = lands_tick + APPEAR_TICKS;
    #[allow(clippy::cast_precision_loss)]
    let appear_duration = round4(APPEAR_TICKS as f64 / f64::from(LOGIC_TICK_RATE));
    #[allow(clippy::cast_precision_loss)]
    let entry_delay = round4(entry_tick as f64 / f64::from(LOGIC_TICK_RATE));
    let spawn_radius = if row.max_count >= 2 {
        q32_to_f64_rounded(row.effect_range)
    } else {
        0.0
    };
    Ok(BattleSkillSpec::Summon {
        summon_unit,
        max_count: row.max_count,
        create_count_per_time: row.create_count_per_time,
        create_interval: q32_to_f64_rounded(row.create_interval),
        lands_tick,
        entry_tick,
        entry_delay,
        appear_duration,
        spawn_radius,
        has_drop_crush: row.appear_type == 2,
    })
}

fn skill_landing_schedule(
    start_time: i64,
    move_time: i64,
    move_speed: i64,
    interval_time: i64,
    sub_effect_count: u32,
) -> Result<(u32, u64, Vec<u64>)> {
    let count = sub_effect_count.max(1);
    let landings = skill_schedule_landings(start_time, move_time, move_speed, interval_time, count)
        .map_err(Error::new)?;
    let landing_ticks = if count > 1 {
        landings.iter().map(|(t, _)| *t).collect()
    } else {
        Vec::new()
    };
    Ok((count, landings[0].0, landing_ticks))
}

fn skill_key(id: i32, fallback: &str) -> Result<String> {
    commander_skill_name(id)
        .map(str::to_owned)
        .ok_or_else(|| Error::new(format!("commander skill {id} ({fallback}) missing name")))
}

fn insert_damage_skills(
    table: &CommanderSkillEffects,
    map: &mut BTreeMap<String, BattleSkillSpec>,
) -> Result<()> {
    for row in table.damage_skills() {
        let (sub_effect_count, lands_tick, landing_ticks) = skill_landing_schedule(
            row.start_time,
            row.sub_effect_move_time,
            row.sub_effect_move_speed,
            row.sub_effect_interval_time,
            row.sub_effect_count,
        )?;
        map.insert(
            skill_key(row.id, &row.name)?,
            BattleSkillSpec::Damage {
                shape: skill_shape(row.effect_range_type, row.id, &row.name)?,
                radius: q32_to_f64_rounded(row.sub_effect_range),
                effect_range: (row.effect_range != row.sub_effect_range && row.effect_range > 0)
                    .then(|| q32_to_f64_rounded(row.effect_range)),
                sub_effect_count,
                lands_tick,
                landing_ticks,
                sub_effect_damage: row.sub_effect_damage,
                crosses_shields: row.cross_advanced_shield,
                direct_hit: row.direct_hit,
                buff: row.buff.as_ref().map(buff_row_to_spec),
            },
        );
    }
    Ok(())
}

fn insert_buff_skills(
    table: &CommanderSkillEffects,
    map: &mut BTreeMap<String, BattleSkillSpec>,
) -> Result<()> {
    for row in table.buff_skills() {
        let lands_tick = skill_lands_on(
            row.start_time,
            row.sub_effect_move_time,
            row.sub_effect_move_speed,
        )
        .map_err(Error::new)?;
        let buff = buff_row_to_spec(&row.buff);
        let harmful = buff.life_change_rate < 0.0
            || buff.move_speed_rate < 0.0
            || buff.amplify_damage_rate > 0.0;
        map.insert(
            skill_key(row.id, &row.name)?,
            BattleSkillSpec::Buff {
                shape: skill_shape(row.effect_range_type, row.id, &row.name)?,
                radius: q32_to_f64_rounded(row.effect_range),
                sub_effect_count: 1,
                lands_tick,
                sub_effect_damage: row.sub_effect_damage,
                energy_shield_damage: row.energy_shield_damage,
                crosses_shields: row.cross_advanced_shield,
                harmful,
                buff,
            },
        );
    }
    Ok(())
}

fn insert_terrain_skills(
    table: &CommanderSkillEffects,
    map: &mut BTreeMap<String, BattleSkillSpec>,
) -> Result<()> {
    for row in table.terrain_skills() {
        let (sub_effect_count, lands_tick, landing_ticks) = skill_landing_schedule(
            row.start_time,
            row.sub_effect_move_time,
            row.sub_effect_move_speed,
            row.sub_effect_interval_time,
            row.sub_effect_count,
        )?;
        let is_oil = row.kind == TerrainKind::Oil;
        map.insert(
            skill_key(row.id, &row.name)?,
            BattleSkillSpec::Terrain {
                terrain_kind: row.kind,
                shape: skill_shape(row.effect_range_type, row.id, &row.name)?,
                radius: q32_to_f64_rounded(row.sub_effect_range),
                sub_effect_count,
                lands_tick,
                landing_ticks,
                grid_size: is_oil.then_some(5.0),
                grid_template: is_oil
                    .then(|| oil_circle_template_mask(row.sub_effect_range))
                    .transpose()
                    .map_err(Error::new)?,
                rounds: row.effect_duration,
                life_time: (row.life_time > 0).then(|| q32_to_f64_rounded(row.life_time)),
                fire_life_time: (row.fire_life_time > 0)
                    .then(|| q32_to_f64_rounded(row.fire_life_time)),
                attack_range_rate: (row.attack_range_change_rate != 0)
                    .then(|| q32_to_f64_rounded(row.attack_range_change_rate)),
                crosses_shields: row.cross_advanced_shield,
                buff: row.buff.as_ref().map(buff_row_to_spec),
            },
        );
    }
    Ok(())
}

fn build_battle_skills(
    units: &UnitConfigs,
    table: &CommanderSkillEffects,
) -> Result<BTreeMap<String, BattleSkillSpec>> {
    let mut map = BTreeMap::new();
    insert_damage_skills(table, &mut map)?;
    insert_buff_skills(table, &mut map)?;
    insert_terrain_skills(table, &mut map)?;

    for row in table.support_skills() {
        let name = skill_key(row.id, &row.name)?;
        map.insert(name, support_skill_to_spec(units, row)?);
    }

    for row in table.shield_skills() {
        let name = skill_key(row.id, &row.name)?;
        let lands_tick = skill_lands_on(
            row.start_time,
            row.sub_effect_move_time,
            row.sub_effect_move_speed,
        )
        .map_err(Error::new)?;
        #[allow(clippy::cast_precision_loss)]
        let lands_delay = round4(lands_tick as f64 / f64::from(LOGIC_TICK_RATE));
        map.insert(
            name,
            BattleSkillSpec::Shield {
                energy: row.energy,
                radius: q32_to_f64_rounded(row.effect_range),
                start_time: q32_to_f64_rounded(row.start_time),
                move_time: q32_to_f64_rounded(row.sub_effect_move_time),
                lands_tick,
                lands_delay,
            },
        );
    }

    for row in table.waypoint_skills() {
        let name = skill_key(row.id, &row.name)?;
        map.insert(
            name,
            BattleSkillSpec::Waypoint {
                radius: q32_to_f64_rounded(row.sub_effect_range),
            },
        );
    }

    Ok(map)
}

fn targets_to_spec(targets: &Targets) -> Result<TargetsSpec> {
    match targets {
        Targets::Every => Ok(TargetsSpec::Every),
        Targets::Air => Ok(TargetsSpec::Air),
        Targets::Ground => Ok(TargetsSpec::Ground),
        Targets::Melee => Ok(TargetsSpec::Melee),
        Targets::Ranged => Ok(TargetsSpec::Ranged),
        Targets::Size(size) => Ok(TargetsSpec::Size { size: *size }),
        Targets::Listed(units) => Ok(TargetsSpec::Units {
            units: units.clone(),
        }),
        Targets::AllOf(list) => Ok(TargetsSpec::AllOf {
            all_of: list
                .iter()
                .map(targets_to_spec)
                .collect::<Result<Vec<_>>>()?,
        }),
        Targets::Refused(reason) => Err(Error::new(format!(
            "catalog cannot export unresolved targets: {reason}"
        ))),
    }
}

fn apply_correction(
    spec: &mut StatModifiersSpec,
    channel: Channel,
    index: Index,
    correction: Correction,
) -> Option<MechanicSpec> {
    let signed_rate = |c: Correction| match c {
        Correction::Rate { add, reduce } => q32_to_f64_rounded(add - reduce),
        Correction::Value(raw) => q32_to_f64_rounded(raw),
    };
    let val = |c: Correction| match c {
        Correction::Value(v) => v,
        Correction::Rate { add, reduce } => add - reduce,
    };
    let _ = channel;
    match index {
        Index::MaxLife => spec.life_rate = Some(signed_rate(correction)),
        Index::AttackDamage => spec.damage_rate = Some(signed_rate(correction)),
        Index::DamageReduceRateBase => {
            spec.damage_reduce_rate_base = Some(signed_rate(correction));
        }
        Index::DamagePerKill => {
            spec.damage_rate_by_kill_count = Some(signed_rate(correction));
        }
        Index::AttackInterval => match correction {
            Correction::Rate { .. } => spec.attack_interval_rate = Some(signed_rate(correction)),
            Correction::Value(raw) => spec.attack_interval_value = Some(q32_to_f64_rounded(raw)),
        },
        Index::AttackRange => match correction {
            Correction::Rate { .. } => spec.attack_range_rate = Some(signed_rate(correction)),
            Correction::Value(mm) => spec.attack_range_value = Some(mm_to_metres(mm)),
        },
        Index::MinAttackRange => spec.min_attack_range_value = Some(mm_to_metres(val(correction))),
        Index::SplashRange => spec.splash_range_value = Some(mm_to_metres(val(correction))),
        Index::MoveSpeed => spec.speed_value = Some(mm_to_metres(val(correction))),
        Index::ProjectileSpeed => spec.projectile_speed_value = Some(mm_to_metres(val(correction))),
        Index::ProjectileLife => spec.projectile_life_rate = Some(signed_rate(correction)),
        Index::ProjectileCount => spec.projectile_count_value = Some(val(correction)),
        Index::ProjectileDuration => {
            spec.projectile_duration_value = Some(q32_to_f64_rounded(val(correction)));
        }
        Index::ProjectileRandomRange => {
            spec.projectile_random_range_value = Some(mm_to_metres(val(correction)));
        }
        Index::RangeAgainst(UnitDomain::Air) => {
            spec.air_range_value = Some(mm_to_metres(val(correction)));
        }
        Index::RangeAgainst(UnitDomain::Ground) => {
            spec.ground_range_value = Some(mm_to_metres(val(correction)));
        }
        Index::ScoreOffsetFor(UnitDomain::Air) => {
            spec.air_target_score_offset = Some(mm_to_metres(val(correction)));
        }
        Index::ScoreOffsetFor(UnitDomain::Ground) => {
            spec.ground_target_score_offset = Some(mm_to_metres(val(correction)));
        }
        Index::DamageRateAgainst(UnitDomain::Air) => {
            spec.air_damage_rate = Some(signed_rate(correction));
        }
        Index::DamageRateAgainst(UnitDomain::Ground) => {
            spec.ground_damage_rate = Some(signed_rate(correction));
        }
        Index::AttackValueFor(UnitDomain::Air) => {
            spec.air_attack_value = Some(val(correction));
        }
        Index::AttackValueFor(UnitDomain::Ground) => {
            spec.ground_attack_value = Some(val(correction));
        }
        Index::RemoteDamage => {
            spec.remote_damage_reduce_rate = Some(signed_rate(correction));
        }
        Index::GroundFireRange => {
            spec.ground_fire_range = Some(q32_to_f64_rounded(val(correction)));
        }
        Index::GroundFireLifeTime => {
            spec.ground_fire_life_time = Some(q32_to_f64_rounded(val(correction)));
        }
        Index::ReduceDamage => spec.reduce_damage_value = Some(val(correction)),
        Index::AmplifyDamage => spec.amplify_damage_rate = Some(signed_rate(correction)),
        Index::InverseLockTarget => return Some(MechanicSpec::InverseLockTarget),
    }
    None
}

fn corrections_to_stats(
    entries: &[(Channel, Index, Correction)],
) -> (StatModifiersSpec, Vec<MechanicSpec>) {
    let mut stats = StatModifiersSpec::default();
    let mut mechanics = Vec::new();
    for &(channel, index, correction) in entries {
        if let Some(mech) = apply_correction(&mut stats, channel, index, correction) {
            mechanics.push(mech);
        }
    }
    (stats, mechanics)
}

fn production_line_to_mechanic(
    units: &UnitConfigs,
    trigger: &'static str,
    line: &ProductionLine,
) -> Result<MechanicSpec> {
    let unit = unit_name_from_type_id(units, line.unit_type_id)?;
    let arrival = match line.arrival {
        Arrival::InPlace => "in_place",
        Arrival::ComesOut => "comes_out",
    };
    let mut spawn_stat_modifiers = StatModifiersSpec::default();
    for &(channel, entry) in &line.make_corrections {
        let _ = apply_correction(
            &mut spawn_stat_modifiers,
            channel,
            entry.index,
            entry.correction,
        );
    }
    Ok(MechanicSpec::SummonProduction {
        trigger,
        unit,
        max_batch: line.max_batch,
        max_alive: line.max_alive,
        per_time: line.per_time,
        interval: q32_to_f64_rounded(line.interval_q32),
        appear_duration: q32_to_f64_rounded(line.appear_q32),
        parent_level: line.parent_level,
        arrival,
        spawn_stat_modifiers,
    })
}

fn buff_reach_to_spec(r: BuffReach) -> ModifierBuffReachSpec {
    let BuffTargets {
        itself,
        own_others,
        opponents,
    } = r.targets;
    ModifierBuffReachSpec {
        range: q32_to_f64_rounded(r.range_q32),
        domains: AttackTargetsSpec {
            ground: r.domains.ground,
            air: r.domains.air,
        },
        itself,
        own_others,
        opponents,
        melee_only: r.melee,
    }
}

fn buff_source_to_mechanic(units: &UnitConfigs, b: &BuffSource) -> Result<MechanicSpec> {
    let (trigger, delay, interval, reach) = match b.trigger {
        BuffTrigger::All(AllCycle {
            delay_q32,
            interval_q32,
            reach,
        }) => (
            "fight_start",
            (delay_q32 != 0).then(|| q32_to_f64_rounded(delay_q32)),
            (interval_q32 != 0).then(|| q32_to_f64_rounded(interval_q32)),
            reach.map(buff_reach_to_spec),
        ),
        BuffTrigger::Around(reach) => ("aura", None, None, Some(buff_reach_to_spec(reach))),
        BuffTrigger::Hit => ("on_hit", None, None, None),
        BuffTrigger::BeHit => ("on_be_hit", None, None, None),
        BuffTrigger::Damaged => ("on_damaged", None, None, None),
    };
    let stacking = b.stacking.map(
        |Stacking {
             max,
             condition,
             resets_on_main_hit,
         }| {
            let (cond_name, distance_step) = match condition {
                StackCondition::Time => ("time", None),
                StackCondition::Distance { metres_q32 } => {
                    ("distance", Some(q32_to_f64_rounded(metres_q32)))
                }
            };
            BuffStackingSpec {
                max,
                condition: cond_name,
                distance_step,
                resets_on_main_hit,
            }
        },
    );
    let dead_summon_unit = match b.summons {
        Some(DeadSummon::SourceType) => Some("self".to_owned()),
        Some(DeadSummon::Unit(id)) => {
            let uid = u32::try_from(id).map_err(|_| Error::new("negative summon unit id"))?;
            Some(unit_name_from_type_id(units, uid)?)
        }
        None => None,
    };
    let range_item = b.range_item.as_ref().map(|t| ModifierBuffRangeItemSpec {
        kind: t.kind,
        radius: q32_to_f64_rounded(t.radius_q32),
        rounds: t.rounds,
        life_time: ticks_opt_to_seconds(t.life_ticks),
    });
    Ok(MechanicSpec::Buff {
        buff: ModifierBuffSpec {
            id: b.buff_id,
            trigger,
            probability: round4(f64::from(b.probability) / 1_000.0),
            duration: q32_to_f64_rounded(b.duration_q32),
            debuff: b.debuff,
            invincible: b.invincible,
            disable_technology: b.disables_technology,
            disable_recover: b.disables_recover,
            amplify_damage_rate: q32_to_f64_rounded(b.amplify_damage_rate),
            damage_rate: q32_to_f64_rounded(b.damage_rate),
            speed_rate: q32_to_f64_rounded(b.speed_rate),
            attack_range_value: b.attack_range_value,
            attack_range_rate: q32_to_f64_rounded(b.attack_range_rate),
            max_life_rate: q32_to_f64_rounded(b.max_life_rate),
            life_change_rate: q32_to_f64_rounded(b.life_change_rate),
            step_time: q32_to_f64_rounded(b.step_q32),
            delay,
            interval,
            reach,
            stacking,
            dead_summon_unit,
            range_item,
        },
    })
}

fn recovery_state_str(state: RecoveryState) -> &'static str {
    match state {
        RecoveryState::Normal => "normal",
        RecoveryState::Underground => "underground",
    }
}

fn collect_tech_mechanics(
    units: &UnitConfigs,
    tech_id: i32,
    tech: &Technology,
    mechanics: &mut Vec<MechanicSpec>,
) -> Result<()> {
    collect_survival_and_defense_mechanics(tech, mechanics);
    collect_offense_and_aura_mechanics(units, tech, mechanics)?;
    collect_mobility_and_summon_mechanics(units, tech, mechanics)?;
    collect_weapon_and_mode_mechanics(units, tech_id, tech, mechanics)
}

fn collect_survival_and_defense_mechanics(tech: &Technology, mechanics: &mut Vec<MechanicSpec>) {
    if let Some(ls) = tech.lifesteal {
        mechanics.push(MechanicSpec::Lifesteal {
            multiplier: q32_to_f64_rounded(ls.multiplier_q32),
            main_skill: ls.main_skill_effect,
            extra_skill: ls.extra_skill_effect,
        });
    }
    if let Some(ar) = tech.auto_recovery {
        mechanics.push(MechanicSpec::AutoRecovery {
            start_time: q32_to_f64_rounded(ar.start_time_q32),
            duration: q32_to_f64_rounded(ar.duration_q32),
            life_rate: q32_to_f64_rounded(ar.life_rate_q32),
            state: recovery_state_str(ar.state),
        });
    }
    if let Some(es) = tech.energy_shield {
        mechanics.push(MechanicSpec::EnergyShield {
            life_rate: q32_to_f64_rounded(es.life_rate_q32),
        });
    }
    if let Some((energy, radius)) = &tech.carried_shield {
        #[allow(clippy::cast_precision_loss)]
        let radius = radius.iter().map(|&r| r as f64).collect();
        mechanics.push(MechanicSpec::Barrier {
            radius,
            energy: energy.clone(),
        });
    }
    if let Some(reduce) = &tech.reduce_damage {
        mechanics.push(MechanicSpec::ArmorReduction {
            reduce_damage_by_level: reduce.clone(),
        });
    }
    if let Some(stealth) = tech.stealth {
        mechanics.push(MechanicSpec::Stealth {
            trigger_life_rate: q32_to_f64_rounded(stealth.trigger_life_rate_q32),
            duration: q32_to_f64_rounded(stealth.duration_q32),
        });
    }
    if let Some(ra) = tech.reactive_armor {
        mechanics.push(MechanicSpec::ReactiveArmor {
            damage_reduce_rate: q32_to_f64_rounded(ra.rate_q32),
            hit_count: ra.count,
        });
    }
    if let Some(w) = &tech.wreckage {
        mechanics.push(MechanicSpec::WreckageRecovery {
            window_seconds: q32_to_f64_rounded(w.time_q32),
            distance_by_level: w.distance.clone(),
            main_skill: w.main_skill_effect,
            extra_skill: w.extra_skill_effect,
        });
    }
    if let Some(rebirth) = &tech.rebirth {
        mechanics.push(MechanicSpec::Rebirth {
            cost_seconds: rebirth.cost_seconds,
            count: rebirth.count,
            rebirthing_duration: q32_to_f64_rounded(rebirth.rebirthing_q32),
            follows_ally: rebirth.follow.is_some(),
        });
    }
    if let Some(rep) = &tech.repair {
        mechanics.push(MechanicSpec::AreaRepair {
            life_by_level: rep.life.clone(),
            max_life_rate: q32_to_f64_rounded(rep.max_life_rate_q32),
            interval: q32_to_f64_rounded(rep.interval_q32),
            range: q32_to_f64_rounded(rep.range_q32),
            enemies: rep.enemies,
            air: rep.air,
        });
    }
    if tech.ignores_speed_rate {
        mechanics.push(MechanicSpec::DebuffImmunity {
            ignored_buffs: Vec::new(),
            ignores_control_beam: false,
            ignores_speed_rate: true,
        });
    }
    if let Some(ss) = &tech.spawn_shield {
        mechanics.push(MechanicSpec::SpawnShield {
            radius_by_level: ss.radius.iter().map(|&r| q32_to_f64_rounded(r)).collect(),
            energy_by_level: ss.energy.clone(),
            attacks: ss.attacks,
            increment: ss.increment,
            max_triggers: ss.max,
        });
    }
}

fn collect_offense_and_aura_mechanics(
    units: &UnitConfigs,
    tech: &Technology,
    mechanics: &mut Vec<MechanicSpec>,
) -> Result<()> {
    collect_offense_mechanics(tech, mechanics);
    collect_target_and_buff_mechanics(units, tech, mechanics)
}

fn collect_offense_mechanics(tech: &Technology, mechanics: &mut Vec<MechanicSpec>) {
    if let Some((life_by_level, ignores_shield)) = &tech.dead_line {
        mechanics.push(MechanicSpec::ExecuteThreshold {
            life_by_level: life_by_level.clone(),
            ignores_shield: *ignores_shield,
        });
    }
    if let Some((dist, group)) = &tech.mech_group {
        let purpose = match group.purpose {
            GroupPurpose::DamageShare => "damage_share",
            GroupPurpose::DamageChange => "damage_boost",
        };
        mechanics.push(MechanicSpec::MechGroup {
            purpose,
            share_distance_by_level: dist.iter().map(|&d| q32_to_f64_rounded(d)).collect(),
            damage_rate: q32_to_f64_rounded(group.damage_rate_q32),
            max_count: group.max_count,
        });
    }
    if let Some((range, life)) = &tech.fire_intensify {
        mechanics.push(MechanicSpec::FireIntensify {
            range_by_level: range.iter().map(|&r| q32_to_f64_rounded(r)).collect(),
            life_time_by_level: life.iter().map(|&l| q32_to_f64_rounded(l)).collect(),
        });
    }
    if let Some(ke) = &tech.kill_explosion {
        mechanics.push(MechanicSpec::KillExplosion {
            damage_by_level: ke.damage.clone(),
            range: mm_to_metres(ke.range),
            chains: ke.chains,
            hits_allies: ke.hits_allies,
            buffed: ke.buffed,
        });
    }
    if let Some(de) = &tech.dead_explosion {
        mechanics.push(MechanicSpec::DeadExplosion {
            damage: de.damage,
            multiplier_by_level: de
                .multiplier
                .iter()
                .map(|&m| q32_to_f64_rounded(m))
                .collect(),
            range_by_level: de.range.iter().map(|&r| q32_to_f64_rounded(r)).collect(),
            hits_allies: de.hits_allies,
        });
    }
    if let Some(ad) = tech.additional_damage {
        mechanics.push(MechanicSpec::AdditionalDamage {
            reduce_life_rate: q32_to_f64_rounded(ad.rate_q32),
            extra_skills: ad.extra_skills,
        });
    }
    if let Some(cr) = &tech.control_recovery {
        mechanics.push(MechanicSpec::ControlBeamRecovery {
            rate_by_level: cr.rate.iter().map(|&r| q32_to_f64_rounded(r)).collect(),
            extra_skills: cr.extra_skills,
        });
    }
    if let Some(chain) = tech.chain {
        mechanics.push(MechanicSpec::ChainLightning {
            select_range: q32_to_f64_rounded(chain.select_range_q32),
            preferred_range: q32_to_f64_rounded(chain.preferred_range_q32),
            delay: q32_to_f64_rounded(chain.delay_q32),
            count: chain.count,
            damage_rate: q32_to_f64_rounded(chain.damage_rate_q32),
        });
    }
    if let Some(sd) = tech.secondary_damage {
        mechanics.push(MechanicSpec::SecondaryDamage {
            damage: sd.damage,
            splash_radius: mm_to_metres(sd.splash_radius),
            hits_main_target: sd.hits_main_target,
            buffed: sd.buffed,
        });
    }
}

fn collect_target_and_buff_mechanics(
    units: &UnitConfigs,
    tech: &Technology,
    mechanics: &mut Vec<MechanicSpec>,
) -> Result<()> {
    if tech.life_priority {
        mechanics.push(MechanicSpec::TargetLifePriority);
    }
    if let Some(dead_acid) = &tech.dead_acid {
        let terrain = dead_acid.as_ref().map_err(|why| Error::new(why.clone()))?;
        let TerrainEffect::Buff { buff, .. } = terrain.effect else {
            return Err(Error::new("dead_acid terrain missing buff effect"));
        };
        #[allow(clippy::cast_precision_loss)]
        let step_time = round4(f64::from(buff.step_ticks) / f64::from(LOGIC_TICK_RATE));
        mechanics.push(MechanicSpec::DeadAcid {
            radius: q32_to_f64_rounded(terrain.radius_q32),
            rounds: terrain.rounds,
            buff: SkillBuffSpec {
                id: buff.id,
                duration: ticks_to_seconds(buff.ticks),
                debuff: buff.debuff,
                invincible: buff.invincible,
                disable_technology: buff.disable_technology,
                can_affect_construction: false,
                can_affect_tower: false,
                move_speed_rate: q32_to_f64_rounded(buff.move_speed_rate),
                amplify_damage_rate: q32_to_f64_rounded(buff.amplify_damage_rate),
                life_change_rate: q32_to_f64_rounded(buff.life_change_rate),
                step_time,
            },
        });
    }
    if let Some(sw) = tech.sweep {
        mechanics.push(MechanicSpec::SweepIntensify {
            width_value: sw.width_value,
            length_value: sw.length_value,
            perpendicular: sw.perpendicular,
            reverse: sw.reverse,
            fixed_direction: sw.fixed_direction,
        });
    }
    if tech.distance_intensify {
        mechanics.push(MechanicSpec::TargetDomainBias);
    }
    if let Some(aa) = tech.air_attack {
        mechanics.push(MechanicSpec::AirAttackToggle {
            extra_skills: aa.extra_skills,
        });
    }
    if let Some(bs) = &tech.buff_source {
        mechanics.push(buff_source_to_mechanic(units, bs)?);
    }
    Ok(())
}

#[allow(clippy::cast_precision_loss)]
fn ratio4(num: i64, denom: i64) -> f64 {
    if denom == 0 {
        0.0
    } else {
        round4(num as f64 / denom as f64)
    }
}

fn collect_mobility_and_summon_mechanics(
    units: &UnitConfigs,
    tech: &Technology,
    mechanics: &mut Vec<MechanicSpec>,
) -> Result<()> {
    if let Some(siege) = &tech.siege_mode {
        let (stat_modifiers, _) = corrections_to_stats(&siege.written);
        mechanics.push(MechanicSpec::SiegeMode {
            stat_modifiers,
            duration: q32_to_f64_rounded(siege.duration_q32),
            animation_delay: q32_to_f64_rounded(siege.animation_delay_q32),
        });
    }
    if let Some(rvo) = tech.rvo_radius_change {
        mechanics.push(MechanicSpec::LooseFormation {
            move_radius: q32_to_f64_rounded(rvo.move_radius_q32),
            near_target_threshold: q32_to_f64_rounded(rvo.near_target_threshold_q32),
        });
    }
    if let Some(clear) = &tech.clear_range_item {
        mechanics.push(MechanicSpec::ClearTerrain {
            radius: clear.radius,
            kinds: clear.kinds.clone(),
        });
    }
    if let Some(fly) = tech.fly {
        mechanics.push(MechanicSpec::DomainSwitch {
            landing_duration: q32_to_f64_rounded(fly.landing_q32),
            extra_skills: fly.extra_skills,
        });
    }
    if let Some(cloak) = tech.cloak {
        mechanics.push(MechanicSpec::Cloak {
            enter_delay: q32_to_f64_rounded(cloak.enter_q32),
            exit_delay: q32_to_f64_rounded(cloak.exit_q32),
        });
    }
    if let Some(burrow) = &tech.burrow {
        mechanics.push(MechanicSpec::Burrow {
            amplify_damage_rate_by_level: burrow
                .amplify_damage_rate
                .iter()
                .map(|&r| q32_to_f64_rounded(r))
                .collect(),
            relieve_distance_by_level: burrow
                .relieve_distance
                .iter()
                .map(|&d| q32_to_f64_rounded(d))
                .collect(),
        });
    }
    if let Some(ma) = tech.move_ability_attack {
        mechanics.push(MechanicSpec::MoveAbilityAttack {
            exit_time_rate: q32_to_f64_rounded(ma.exit_time_rate_q32),
            trigger_count: ma.trigger_count,
            damage_rate: q32_to_f64_rounded(ma.damage_rate_q32),
            splash_range: q32_to_f64_rounded(ma.splash_range_q32),
        });
    }
    if let Some(mr) = tech.move_ability_range_item {
        mechanics.push(MechanicSpec::MoveAbilityTerrain {
            kind: "fog_sand",
            range: q32_to_f64_rounded(mr.range),
            life_time: q32_to_f64_rounded(mr.life_time),
            attack_range_rate: q32_to_f64_rounded(mr.attack_range_rate),
            remote_damage_rate: q32_to_f64_rounded(mr.remote_damage_rate),
        });
    }
    if let Some(ui) = tech.interception {
        let ic = &ui.interception;
        mechanics.push(MechanicSpec::InterceptMissile {
            weapons: ui.weapons,
            preemptive: ui.preemptive,
            attack: ic.attack,
            range_min: q32_to_f64_rounded(ic.range_min_q32),
            range_max: q32_to_f64_rounded(ic.range_max_q32),
            prepare_time: ticks_to_seconds(ic.prepare_ticks),
            interval: ticks_to_seconds(ic.interval_ticks),
            cooling_time: ticks_to_seconds(ic.cooling_ticks),
            rise_interval: ticks_to_seconds(ic.rise_ticks),
            decline: ratio4(ic.decline, ic.attack),
            lower_limit: ratio4(ic.lower, ic.attack),
            rise: ratio4(ic.rise, ic.attack),
            probability: round4(f64::from(ic.probability) / 1_000.0),
        });
    }
    if let Some(prod) = &tech.production {
        mechanics.push(production_line_to_mechanic(units, "periodic", prod)?);
    }
    if let Some(ds) = &tech.dead_summon {
        mechanics.push(MechanicSpec::SummonOnDeath {
            unit: unit_name_from_type_id(units, ds.unit_type_id)?,
            counts_by_level: ds.counts.clone(),
            parent_level: ds.parent_level,
        });
    }
    if let Some(surf) = &tech.surfacing_line {
        mechanics.push(production_line_to_mechanic(units, "on_surface", surf)?);
    }
    Ok(())
}

fn buff_config_to_spec(b: &BuffConfig) -> ExtraWeaponBuffSpec {
    ExtraWeaponBuffSpec {
        id: b.id,
        duration: round4(b.duration),
        step_time: round4(b.step_time),
        debuff: b.debuff,
        invincible: b.invincible,
        disable_technology: b.disable_technology,
        move_speed_value: b.move_speed_value,
        move_speed_rate: q32_to_f64_rounded(b.move_speed_rate),
        amplify_damage_rate: q32_to_f64_rounded(b.amplify_damage_rate),
        attack_range_value: b.attack_range_value,
        current_life_rate: q32_to_f64_rounded(b.current_life_rate),
    }
}

fn resolve_incompatible_techs(
    unit_id_i32: i32,
    unit_cfg: &UnitConfig,
    incompatible_skills: &[i32],
) -> Result<Vec<String>> {
    let mut names = Vec::with_capacity(incompatible_skills.len());
    for &skill_id in incompatible_skills {
        let other = unit_cfg
            .extra_weapons
            .iter()
            .find(|ew| ew.skill == skill_id)
            .ok_or_else(|| {
                Error::new(format!(
                    "unit {} references unknown incompatible extra skill {skill_id}",
                    unit_cfg.type_name
                ))
            })?;
        let tech_name = unit_technology_name(unit_id_i32, other.technology).ok_or_else(|| {
            Error::new(format!(
                "technology {} for {} missing public name",
                other.technology, unit_cfg.type_name
            ))
        })?;
        names.push(tech_name.to_owned());
    }
    Ok(names)
}

fn extra_weapon_to_mechanic(
    units: &UnitConfigs,
    unit_id_i32: i32,
    unit_cfg: &UnitConfig,
    ew: &ExtraWeaponConfig,
) -> Result<MechanicSpec> {
    let production = ew
        .production
        .as_ref()
        .map(|p| {
            Ok::<_, Error>(ExtraWeaponProductionSpec {
                unit: unit_name_from_type_id(units, p.unit_type_id)?,
                parent_level: p.level == ProductionLevel::Parent,
                max_batch: p.max_batch,
                max_alive: p.max_alive,
                per_time: p.per_time,
                interval: round4(p.interval),
                appear_duration: round4(p.appear),
            })
        })
        .transpose()?;
    let preemptive_incompatible_techs = ew
        .preemptive
        .as_ref()
        .and_then(|p| p.ammo_empty.as_ref())
        .map(|a| resolve_incompatible_techs(unit_id_i32, unit_cfg, &a.incompatible))
        .transpose()?
        .unwrap_or_default();
    Ok(MechanicSpec::ExtraWeapon {
        use_main_skill_range: ew.use_main_skill_range,
        ignore_equipment: ew.ignore_equipment,
        loading_type: ew.loading_type,
        damage_by_level: ew.damage_by_level.clone(),
        damage_rate: round4(ew.damage_rate),
        shield_damage: ew.shield_damage,
        fire_life_time: ew
            .fire
            .as_ref()
            .map(|f| f.life_time.iter().map(|&t| round4(t)).collect()),
        oil_fire_life_time: ew
            .oil
            .as_ref()
            .map(|o| o.fire_life_time.iter().map(|&t| round4(t)).collect()),
        fog_attack_range_rate: ew.fog.as_ref().map(|f| round4(f.attack_range_rate)),
        buff: ew.buff.as_ref().map(buff_config_to_spec),
        production,
        preemptive_life_below: ew
            .preemptive
            .as_ref()
            .and_then(|p| p.life_below)
            .map(round4),
        preemptive_buff: ew
            .preemptive
            .as_ref()
            .and_then(|p| p.buff.as_ref())
            .map(buff_config_to_spec),
        preemptive_ammo_empty_transition: ew
            .preemptive
            .as_ref()
            .and_then(|p| p.ammo_empty.as_ref())
            .map(|a| round4(a.transition)),
        preemptive_incompatible_techs,
        rocket_punch_life_conditions: ew
            .rocket_punch
            .as_ref()
            .map(|r| r.life_conditions.iter().map(|&c| round4(c)).collect()),
        rocket_punch_triggers: ew.rocket_punch.as_ref().map(|r| r.trigger_count),
        explosion: ew.explosion.as_ref().map(|e| UnitExplosionSpec {
            damage: e.damage,
            damage_multiplier: round4(e.damage_multiplier),
            friendly_fire: e.friendly_fire,
            dead_fire: e.dead_fire.map(|df| DeadFireSpec {
                life_time: df.life_time,
                radius: df.radius,
            }),
        }),
        attack: build_attack_spec(&ew.attack),
    })
}

fn collect_weapon_and_mode_mechanics(
    units: &UnitConfigs,
    tech_id: i32,
    tech: &Technology,
    mechanics: &mut Vec<MechanicSpec>,
) -> Result<()> {
    let unit_cfg = units.get(&tech.unit).ok_or_else(|| {
        Error::new(format!(
            "technology {} references unknown unit {}",
            tech_id, tech.unit
        ))
    })?;
    let unit_id_i32 = i32::try_from(unit_cfg.unit_type_id)
        .map_err(|_| Error::new("unit type id overflows i32"))?;
    let extra_weapon = unit_cfg
        .extra_weapons
        .iter()
        .find(|ew| ew.technology == tech_id);

    if let Some(melee) = tech.melee {
        let ammo_empty = extra_weapon
            .and_then(|ew| ew.preemptive.as_ref())
            .and_then(|p| p.ammo_empty.as_ref());
        let transition = ammo_empty.map(|a| round4(a.transition));
        let incompatible_techs = ammo_empty
            .map(|a| resolve_incompatible_techs(unit_id_i32, unit_cfg, &a.incompatible))
            .transpose()?
            .unwrap_or_default();
        let weapon_damage_rate = extra_weapon.map_or(0.0, |ew| round4(ew.damage_rate));
        let melee_attack = extra_weapon.map(|ew| build_attack_spec(&ew.attack));
        mechanics.push(MechanicSpec::MeleeMode {
            ammo: melee.ammo,
            extra_ammo: melee.extra_ammo,
            life_rate: q32_to_f64_rounded(melee.life_rate_q32),
            damage_rate: q32_to_f64_rounded(melee.damage_rate_q32),
            weapon_damage_rate,
            speed_value: melee.speed_value,
            recovers_life: melee.recovers_life,
            recovery_ignores_disable: melee.recovery_ignores_disable,
            transition,
            incompatible_techs,
            melee_attack,
        });
    } else if let Some(ew) = extra_weapon {
        mechanics.push(extra_weapon_to_mechanic(units, unit_id_i32, unit_cfg, ew)?);
    }
    Ok(())
}

fn build_technologies(
    units: &UnitConfigs,
    tech_table: &TechnologyEffects,
) -> Result<BTreeMap<String, BTreeMap<String, TechnologySpec>>> {
    let mut grouped: BTreeMap<String, BTreeMap<String, TechnologySpec>> = BTreeMap::new();
    for (id, tech) in tech_table.iter() {
        let unit_cfg = units.get(&tech.unit).ok_or_else(|| {
            Error::new(format!(
                "technology {id} references unknown unit {}",
                tech.unit
            ))
        })?;
        let unit_id_i32 = i32::try_from(unit_cfg.unit_type_id)
            .map_err(|_| Error::new("unit type id overflows i32"))?;
        let name = unit_technology_name(unit_id_i32, id).ok_or_else(|| {
            Error::new(format!(
                "technology {id} for {} missing public name",
                tech.unit
            ))
        })?;

        let levels = tech
            .effect
            .as_ref()
            .map_err(|why| Error::new(why.clone()))?;
        let mut level_specs = Vec::with_capacity(levels.len());
        let mut mechanics = Vec::new();
        for (idx, written) in levels.iter().enumerate() {
            let (mut stats, level_mechs) = corrections_to_stats(written);
            if let Some(&rate_q32) = tech.exp_rate.get(idx).or_else(|| tech.exp_rate.last())
                && rate_q32 != 0
            {
                stats.exp_rate = Some(q32_to_f64_rounded(rate_q32));
            }
            if idx == 0 {
                mechanics.extend(level_mechs);
            }
            level_specs.push(stats);
        }

        let (stat_modifiers, stat_modifiers_by_level) = if level_specs.is_empty() {
            (StatModifiersSpec::default(), Vec::new())
        } else {
            let first = &level_specs[0];
            if level_specs.iter().all(|s| s == first) {
                (first.clone(), Vec::new())
            } else {
                (StatModifiersSpec::default(), level_specs)
            }
        };

        collect_tech_mechanics(units, id, tech, &mut mechanics)?;

        grouped.entry(tech.unit.clone()).or_default().insert(
            name.to_owned(),
            TechnologySpec {
                stat_modifiers,
                stat_modifiers_by_level,
                ignores_emp: !tech.can_disable,
                mechanics,
            },
        );
    }
    Ok(grouped)
}

fn build_equipments(
    units: &UnitConfigs,
    eq_table: &EquipmentEffects,
) -> Result<BTreeMap<String, EquipmentSpec>> {
    let mut map = BTreeMap::new();
    for (id, eq) in eq_table.iter() {
        let name = equipment_name(id)
            .ok_or_else(|| Error::new(format!("equipment {id} missing public name")))?;
        let written = eq.effect.as_ref().map_err(|why| Error::new(why.clone()))?;
        let (stat_modifiers, mut mechanics) = corrections_to_stats(written);

        if let Some(ls) = eq.lifesteal {
            mechanics.push(MechanicSpec::Lifesteal {
                multiplier: q32_to_f64_rounded(ls.multiplier_q32),
                main_skill: ls.main_skill_effect,
                extra_skill: ls.extra_skill_effect,
            });
        }
        if let Some(ar) = eq.auto_recovery {
            mechanics.push(MechanicSpec::AutoRecovery {
                start_time: q32_to_f64_rounded(ar.start_time_q32),
                duration: q32_to_f64_rounded(ar.duration_q32),
                life_rate: q32_to_f64_rounded(ar.life_rate_q32),
                state: recovery_state_str(ar.state),
            });
        }
        if let Some(es) = eq.energy_shield {
            mechanics.push(MechanicSpec::EnergyShield {
                life_rate: q32_to_f64_rounded(es.life_rate_q32),
            });
        }
        if let Some(cs) = eq.carried_shield {
            #[allow(clippy::cast_precision_loss)]
            let r = cs.radius as f64;
            mechanics.push(MechanicSpec::Barrier {
                radius: vec![r],
                energy: vec![cs.energy],
            });
        }
        if let Some(bs) = &eq.buff_source {
            mechanics.push(buff_source_to_mechanic(units, bs)?);
        }
        if !eq.ignored_buffs.is_empty() || eq.ignores_control_beam {
            mechanics.push(MechanicSpec::DebuffImmunity {
                ignored_buffs: eq.ignored_buffs.clone(),
                ignores_control_beam: eq.ignores_control_beam,
                ignores_speed_rate: false,
            });
        }
        if let Some(prod) = &eq.production {
            mechanics.push(production_line_to_mechanic(units, "periodic", prod)?);
        }
        if eq.important {
            mechanics.push(MechanicSpec::ImportantUnit);
        }

        if stat_modifiers.is_empty() && mechanics.is_empty() {
            continue;
        }
        let targets = targets_to_spec(&eq.targets)?;
        map.insert(
            name.to_owned(),
            EquipmentSpec {
                targets,
                reaches_extra_skills: eq.reaches_extra_skills,
                stat_modifiers,
                mechanics,
            },
        );
    }
    Ok(map)
}

fn officer_to_side_modifier(id: i32, officer: &Officer) -> Result<SideModifierSpec> {
    if officer.contraption_rates.shield_energy != 0 {
        return Ok(SideModifierSpec {
            targets: TargetsSpec::Contraption {
                contraption: "shield",
            },
            stat_modifiers: StatModifiersSpec {
                energy_shield_rate: Some(q32_to_f64_rounded(
                    officer.contraption_rates.shield_energy,
                )),
                ..StatModifiersSpec::default()
            },
        });
    }
    if officer.contraption_rates.missile_damage != 0 {
        return Ok(SideModifierSpec {
            targets: TargetsSpec::Contraption {
                contraption: "missile",
            },
            stat_modifiers: StatModifiersSpec {
                missile_damage_rate: Some(q32_to_f64_rounded(
                    officer.contraption_rates.missile_damage,
                )),
                ..StatModifiersSpec::default()
            },
        });
    }
    if officer.super_deployment_time_rate != 0 {
        return Ok(SideModifierSpec {
            targets: TargetsSpec::SuperDeployment,
            stat_modifiers: StatModifiersSpec {
                super_deployment_time_rate: Some(q32_to_f64_rounded(
                    officer.super_deployment_time_rate,
                )),
                ..StatModifiersSpec::default()
            },
        });
    }
    let (mut stat_modifiers, mechanics) = corrections_to_stats(&officer.effect);
    if !mechanics.is_empty() {
        return Err(Error::new(format!(
            "officer {id} produced unexpected non-numeric mechanic"
        )));
    }
    if officer.exp_rate != 0 {
        stat_modifiers.exp_rate = Some(q32_to_f64_rounded(officer.exp_rate));
    }
    Ok(SideModifierSpec {
        targets: targets_to_spec(&officer.targets)?,
        stat_modifiers,
    })
}

fn build_officers_and_blueprints(
    doc: &CompiledCatalog,
    officer_table: &OfficerEffects,
) -> Result<(
    BTreeMap<String, SideModifierSpec>,
    BTreeMap<String, SideModifierSpec>,
)> {
    let mut officers = BTreeMap::new();
    let mut blueprints = BTreeMap::new();
    for (id, officer) in officer_table.iter() {
        let spec = officer_to_side_modifier(id, officer)?;
        if let Some(bp_id) = doc.chain_blueprint(id) {
            let bp_name = blueprint_name(bp_id)
                .ok_or_else(|| Error::new(format!("blueprint {bp_id} missing public name")))?;
            blueprints.insert(bp_name.to_owned(), spec);
        } else {
            let name = officer_name(id)
                .ok_or_else(|| Error::new(format!("officer {id} missing public name")))?;
            officers.insert(name.to_owned(), spec);
        }
    }
    Ok((officers, blueprints))
}

fn build_energy_tower_skills(
    tower_skills: &EnergyTowerSkillEffects,
) -> Result<BTreeMap<String, SideModifierSpec>> {
    let mut map = BTreeMap::new();
    for (id, skill) in tower_skills.iter() {
        let name = energy_tower_skill_name(id)
            .ok_or_else(|| Error::new(format!("energy tower skill {id} missing name")))?;
        let (stat_modifiers, mechanics) = corrections_to_stats(&skill.effect);
        if !mechanics.is_empty() {
            return Err(Error::new(format!(
                "energy tower skill {id} produced unexpected non-numeric mechanic"
            )));
        }
        map.insert(
            name.to_owned(),
            SideModifierSpec {
                targets: targets_to_spec(&skill.targets)?,
                stat_modifiers,
            },
        );
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::combat_catalog;

    fn assert_all_numbers_finite(value: &Value) {
        match value {
            Value::Number(num) => assert!(num.as_f64().is_some_and(f64::is_finite)),
            Value::Array(items) => items.iter().for_each(assert_all_numbers_finite),
            Value::Object(map) => map.values().for_each(assert_all_numbers_finite),
            Value::Null | Value::Bool(_) | Value::String(_) => {}
        }
    }

    #[test]
    fn catalog_exports_complete_combat_closure() {
        let cat = combat_catalog().expect("combat catalog builds cleanly");
        assert_all_numbers_finite(&cat);
        assert_eq!(cat["version"], mechcore_document::version());
        assert_eq!(cat["build"], mechcore_document::game_build());
        assert_eq!(cat["constants"]["tick_rate"], 20);
        assert_eq!(cat["constants"]["max_fight_ticks"], 2360);
        assert_eq!(cat["constants"]["experience"]["assist_exp_range"], 65.0);

        let units = cat["units"].as_object().unwrap();
        assert_eq!(units.len(), 35);
        assert_eq!(units["marksman"]["deployable"], true);
        assert_eq!(
            units["marksman"]["footprint"],
            serde_json::json!({"width": 20, "depth": 20})
        );
        assert_eq!(units["marksman"]["slot_size"], 20);
        assert_eq!(
            units["crawler"]["footprint"],
            serde_json::json!({"width": 50, "depth": 20})
        );
        assert_eq!(units["crawler"]["slot_size"], 6);
        assert_eq!(units["hound"]["slot_size"], 13);
        assert_eq!(units["larva"]["deployable"], false);
        assert!(units["larva"].get("footprint").is_none());
        assert!(units["larva"].get("slot_size").is_none());
        assert_eq!(units["spider_mine"]["deployable"], false);
        assert!(units["spider_mine"].get("footprint").is_none());
        assert!(units["spider_mine"].get("slot_size").is_none());
        for (name, unit) in units {
            assert_eq!(unit["reactor_score"].as_array().unwrap().len(), 9, "{name}");
            assert_eq!(unit["upgrade_exp"].as_array().unwrap().len(), 8, "{name}");
            assert_eq!(unit["loot_exp"].as_array().unwrap().len(), 9, "{name}");
        }

        let tower_levels = cat["tower"]["levels"].as_array().unwrap();
        let max_lives: Vec<_> = tower_levels
            .iter()
            .map(|l| l["max_life"].as_i64().unwrap())
            .collect();
        assert_eq!(max_lives, vec![3400, 23_400, 59_400, 131_400, 235_400]);
        assert_eq!(cat["tower"]["exp"], 100);
        assert_eq!(
            cat["tower"]["footprint"],
            serde_json::json!({"width": 20, "depth": 20})
        );
        assert_eq!(
            cat["tower"]["positions"],
            serde_json::json!([
                {"name": "energy_tower", "index": 0, "position": {"x": -140, "y": -170}},
                {"name": "research_center", "index": 1, "position": {"x": 140, "y": -170}}
            ])
        );

        let constructions = cat["constructions"].as_object().unwrap();
        assert_eq!(constructions.len(), 3);
        assert_eq!(
            constructions["defensive_wall"]["footprint"],
            serde_json::json!({"width": 60, "depth": 10})
        );
        let contraptions = cat["contraptions"].as_object().unwrap();
        assert_eq!(contraptions.len(), 3);
        assert_eq!(
            contraptions["interceptor"]["footprint"],
            serde_json::json!({"width": 30, "depth": 30})
        );
        assert!(contraptions["shield"].get("footprint").is_none());
        assert!(contraptions["missile"].get("footprint").is_none());

        let skills = cat["battle_skills"].as_object().unwrap();
        assert_eq!(skills.len(), 22);
        assert!(!skills.contains_key("field_recovery"));
        assert!(!skills.contains_key("redeployment"));
        assert!(!skills.contains_key("intensive_training"));

        let techs = cat["technologies"].as_object().unwrap();
        assert_eq!(techs.len(), 33);
        let tech_count: usize = techs.values().map(|m| m.as_object().unwrap().len()).sum();
        assert_eq!(tech_count, 241);

        let equipments = cat["equipments"].as_object().unwrap();
        assert_eq!(equipments.len(), 22);
        assert!(!equipments.contains_key("deployment_module"));

        let officers = cat["officers"].as_object().unwrap();
        assert_eq!(officers.len(), 63);
        assert!(!officers.contains_key("defense_enhancement"));
        assert!(!officers.contains_key("attack_enhancement"));

        assert_eq!(cat["blueprints"].as_object().unwrap().len(), 4);
        assert_eq!(cat["energy_tower_skills"].as_object().unwrap().len(), 2);
    }

    #[test]
    fn catalog_exports_complete_economy_closure() {
        let cat = combat_catalog().expect("catalog builds cleanly");
        let econ = &cat["economy"];
        assert!(econ.is_object());
        assert_eq!(econ["constants"]["buys_per_round"], 2);
        assert_eq!(econ["constants"]["unlocks_per_round"], 1);
        assert_eq!(econ["constants"]["contraptions_per_round"], 8);
        assert_eq!(econ["constants"]["technology_repeat_step"], 200);
        assert_eq!(econ["constants"]["reinforce_decline"], 50);
        assert_eq!(econ["round_supply"]["first"], 200);
        assert_eq!(econ["round_supply"]["increase"], 200);
        assert_eq!(econ["round_supply"]["max"], 4000);
        assert_eq!(econ["units"].as_object().unwrap().len(), 33);
        assert_eq!(econ["units"]["fortress"]["supply"], 400);
        assert_eq!(econ["units"]["fortress"]["unlock_supply"], 200);
        assert_eq!(econ["units"]["fortress"]["upgrade_supply"], 200);
        assert_eq!(econ["officers"].as_object().unwrap().len(), 104);
        assert_eq!(econ["blueprints"].as_object().unwrap().len(), 7);
        assert_eq!(econ["equipments"].as_object().unwrap().len(), 23);
        assert_eq!(econ["energy_tower_skills"].as_object().unwrap().len(), 5);
        assert_eq!(econ["commander_skills"].as_object().unwrap().len(), 25);
        assert_eq!(econ["advance_teams"].as_object().unwrap().len(), 29);
        assert_eq!(
            econ["reinforcements"]["ordinary_cards"]
                .as_object()
                .unwrap()
                .len(),
            128
        );
        assert_eq!(
            econ["reinforcements"]["unit_cards"]
                .as_array()
                .unwrap()
                .len(),
            537
        );
        assert_eq!(
            econ["reinforcements"]["unit_pools"]
                .as_object()
                .unwrap()
                .len(),
            55
        );
    }

    #[test]
    fn catalog_technologies_and_equipments_have_non_empty_effects() {
        let cat = combat_catalog().unwrap();
        for (unit, map) in cat["technologies"].as_object().unwrap() {
            for (tech, spec) in map.as_object().unwrap() {
                let has_effect = spec.get("stat_modifiers").is_some()
                    || spec.get("stat_modifiers_by_level").is_some()
                    || spec.get("mechanics").is_some();
                assert!(has_effect, "{unit}.{tech} exported no combat effects");
            }
        }
        for (eq, spec) in cat["equipments"].as_object().unwrap() {
            let has_effect =
                spec.get("stat_modifiers").is_some() || spec.get("mechanics").is_some();
            assert!(has_effect, "equipment {eq} exported no combat effects");
        }
    }

    #[test]
    fn catalog_spot_checks_complex_units_skills_and_modifiers() {
        let cat = combat_catalog().unwrap();
        let techs = &cat["technologies"];

        assert_eq!(
            techs["fortress"]["elite_marksman"]["stat_modifiers_by_level"]
                .as_array()
                .unwrap()
                .len(),
            9
        );
        assert!(
            techs["centurion"]["melee_mode"]["mechanics"][0]
                .get("melee_attack")
                .is_some()
        );
        assert_eq!(
            techs["tarantula"]["spider_mine"]["mechanics"][0]["production"]["unit"],
            "spider_mine"
        );
        assert_eq!(
            techs["fire_badger"]["scorching_charge"]["mechanics"][0]["preemptive_buff"]["move_speed_value"],
            60
        );
        assert_eq!(
            techs["sandworm"]["replicate"]["mechanics"][0]["unit"],
            "larva"
        );
        assert_eq!(
            techs["wasp"]["electromagnetic_shot"]["mechanics"][0]["buff"]["disable_technology"],
            true
        );

        let officers = &cat["officers"];
        assert_eq!(
            officers["advanced_shield_device"]["targets"]["kind"],
            "contraption"
        );
        assert_eq!(
            officers["advanced_shield_device"]["targets"]["contraption"],
            "shield"
        );
        assert_eq!(
            officers["advanced_missile_device"]["targets"]["contraption"],
            "missile"
        );
        assert_eq!(
            officers["quick_teleport"]["targets"]["kind"],
            "super_deployment"
        );

        assert_eq!(
            cat["battle_skills"]["rhino_assault"]["has_drop_crush"],
            true
        );
        assert_eq!(
            cat["battle_skills"]["underground_threat"]["has_drop_crush"],
            false
        );
        assert_eq!(
            cat["blueprints"]["attack_enhancement"]["stat_modifiers"]["damage_rate"],
            0.12
        );
    }

    #[test]
    fn catalog_exports_weapon_topology_buff_ids_and_summon_schedule() {
        let cat = combat_catalog().unwrap();

        let raiden_weapons = &cat["units"]["raiden"]["attack"]["weapons"];
        assert_eq!(raiden_weapons["mode"], "group");
        assert_eq!(raiden_weapons["weapon_count"], 3);
        assert_eq!(raiden_weapons["per_skill"], 1);
        assert_eq!(raiden_weapons["fixed_to_body"], true);
        assert_eq!(raiden_weapons["fusillade"], true);
        assert_eq!(raiden_weapons["allow_same_target"], false);

        let mountain_atk = &cat["units"]["mountain"]["attack"];
        assert_eq!(mountain_atk["interval_offset"], 0.5);
        assert_eq!(mountain_atk["cooling"], 0.5);
        assert_eq!(mountain_atk["weapons"]["mode"], "standalone");
        assert_eq!(mountain_atk["weapons"]["weapon_count"], 4);
        assert_eq!(mountain_atk["weapons"]["mount"], "mech_body");
        assert_eq!(mountain_atk["weapons"]["arcs"].as_array().unwrap().len(), 4);

        let abyss_sweep = &cat["units"]["abyss"]["attack"]["path"];
        assert_eq!(abyss_sweep["type"], "sweep");
        let hit_caps = abyss_sweep["hit_caps"].as_array().unwrap();
        assert_eq!(hit_caps.len(), 2);
        assert_eq!(hit_caps[0]["radius"], 3.9);
        assert_eq!(hit_caps[0]["hits"], 1);
        assert_eq!(hit_caps[1]["radius"], 4.1);
        assert_eq!(hit_caps[1]["hits"], 2);
        assert_eq!(
            cat["technologies"]["abyss"]["disintegration"]["mechanics"][0]["ignore_equipment"],
            true
        );

        let mp_laser = &cat["units"]["melting_point"]["attack"]["path"];
        assert_eq!(mp_laser["type"], "laser");
        assert_eq!(mp_laser["damage_multipliers"].as_array().unwrap().len(), 29);

        assert_eq!(cat["tower"]["levels"][0]["destroyed_buff_id"], 1);
        assert_eq!(cat["contraptions"]["missile"]["buff"]["id"], 20001);
        let aam = &cat["equipments"]["anti_interference_module"];
        assert_eq!(aam["reaches_extra_skills"], true);
        assert!(
            aam["mechanics"][0]["ignored_buffs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_u64() == Some(1))
        );
        assert_eq!(
            cat["equipments"]["explosive_ammo"]["reaches_extra_skills"],
            false
        );

        let rhino = &cat["battle_skills"]["rhino_assault"];
        assert_eq!(rhino["lands_tick"], 28);
        assert_eq!(rhino["entry_tick"], 48);
        assert_eq!(rhino["entry_delay"], 2.4);
        assert_eq!(rhino["spawn_radius"], 0.0);

        let ut = &cat["battle_skills"]["underground_threat"];
        assert_eq!(ut["lands_tick"], 28);
        assert_eq!(ut["entry_tick"], 48);
        assert_eq!(ut["entry_delay"], 2.4);
        assert_eq!(ut["spawn_radius"], 32.0);

        let vortex_twin = &cat["technologies"]["vortex"]["electromagnetic_twin"]["mechanics"][0];
        assert_eq!(vortex_twin["spawn_stat_modifiers"]["life_rate"], -1.0);
        assert_eq!(vortex_twin["spawn_stat_modifiers"]["damage_rate"], -0.7);

        let dual_wield = &cat["technologies"]["centurion"]["dual_wield"]["mechanics"][0];
        assert_eq!(dual_wield["loading_type"], true);
        let melee_mode = &cat["technologies"]["centurion"]["melee_mode"]["mechanics"][0];
        assert!(
            melee_mode["incompatible_techs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "dual_wield")
        );
    }

    #[test]
    fn catalog_exports_rvo_shield_landing_tower_stacking_and_extra_paths() {
        let cat = combat_catalog().unwrap();

        let rhino_rvo = &cat["units"]["rhino"]["rvo"];
        assert_eq!(rhino_rvo["size"], "l");
        assert!(rhino_rvo["outer_radius"].as_f64().unwrap() > 0.0);
        assert!(rhino_rvo["inner_radius"].as_f64().unwrap() > 0.0);
        assert!(rhino_rvo["collider_priority"].as_i64().unwrap() > 0);
        assert!(rhino_rvo["priority"].as_f64().unwrap() >= 0.0);

        assert_eq!(
            cat["units"]["mountain"]["attack"]["default_rotation_search"],
            true
        );

        let swarm_path =
            &cat["technologies"]["abyss"]["swarm_missiles"]["mechanics"][0]["attack"]["path"];
        assert_eq!(swarm_path["type"], "projectile");
        assert_eq!(swarm_path["extra_search_range"], 20.0);
        assert_eq!(swarm_path["pre_flight_height"], 40.0);

        let hacker_beam = &cat["units"]["hacker"]["attack"]["path"];
        assert_eq!(hacker_beam["type"], "control_beam");
        assert!(
            hacker_beam["keeps_buffs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_u64() == Some(6020))
        );

        let destroyed_buff = &cat["tower"]["destroyed_buff"];
        assert_eq!(destroyed_buff["divide"], 1);
        assert_eq!(destroyed_buff["additive"], true);

        let shield = &cat["battle_skills"]["shield_airdrop"];
        assert_eq!(shield["lands_tick"], 23);
        assert_eq!(shield["lands_delay"], 1.15);

        let melee_mode = &cat["technologies"]["centurion"]["melee_mode"]["mechanics"][0];
        assert_eq!(melee_mode["weapon_damage_rate"], 1.0);
    }

    #[test]
    fn catalog_exports_battle_skill_geometry_schedules_and_oil_template() {
        let cat = combat_catalog().unwrap();
        let skills = &cat["battle_skills"];

        for (name, radius) in [
            ("missile_strike", 40.0),
            ("nuke", 100.0),
            ("orbital_javelin", 30.0),
            ("heavy_missile_strike", 40.0),
        ] {
            let spec = &skills[name];
            assert_eq!(spec["shape"], "point", "{name}");
            assert_eq!(spec["radius"], radius, "{name}");
            assert!(spec.get("effect_range").is_none(), "{name}");
            assert_eq!(spec["sub_effect_count"], 1, "{name}");
            assert!(spec["lands_tick"].as_u64().unwrap() > 0, "{name}");
            assert!(spec.get("landing_ticks").is_none(), "{name}");
        }

        let ion = &skills["ion_blast"];
        assert_eq!(ion["shape"], "line");
        assert_eq!(ion["radius"], 20.0);
        assert_eq!(ion["effect_range"], 180.0);
        assert_eq!(ion["sub_effect_count"], 60);
        let ion_ticks = ion["landing_ticks"].as_array().unwrap();
        assert_eq!(ion_ticks.len(), 60);
        let ion_first = ion["lands_tick"].as_u64().unwrap();
        assert_eq!(ion_ticks[0], ion_first);
        assert_eq!(ion_ticks[1], ion_first + 5);
        assert_eq!(ion_ticks[2], ion_first + 11);

        for (name, count) in [("orbital_bombardment", 15_usize), ("lightning_storm", 30)] {
            let spec = &skills[name];
            assert_eq!(spec["shape"], "random_circle", "{name}");
            assert_eq!(spec["radius"], 30.0, "{name}");
            assert_eq!(spec["effect_range"], 130.0, "{name}");
            assert_eq!(spec["sub_effect_count"], count as u64, "{name}");
            assert_eq!(
                spec["landing_ticks"].as_array().unwrap().len(),
                count,
                "{name}"
            );
            assert_eq!(spec["landing_ticks"][0], spec["lands_tick"], "{name}");
        }

        for (name, radius) in [
            ("electromagnetic_impact", 60.0),
            ("electromagnetic_blast", 130.0),
            ("photon_emission", 110.0),
        ] {
            let spec = &skills[name];
            assert_eq!(spec["shape"], "point", "{name}");
            assert_eq!(spec["radius"], radius, "{name}");
            assert_eq!(spec["sub_effect_count"], 1, "{name}");
            assert!(spec["lands_tick"].as_u64().unwrap() > 0, "{name}");
        }

        for (name, radius) in [
            ("incendiary_bomb", 40.0),
            ("sticky_oil_bomb", 30.0),
            ("smoke_bomb", 50.0),
            ("acid_blast", 40.0),
        ] {
            let spec = &skills[name];
            assert_eq!(spec["shape"], "line", "{name}");
            assert_eq!(spec["radius"], radius, "{name}");
            assert_eq!(spec["sub_effect_count"], 7, "{name}");
            let first = spec["lands_tick"].as_u64().unwrap();
            let ticks = spec["landing_ticks"].as_array().unwrap();
            assert_eq!(ticks.len(), 7, "{name}");
            assert_eq!(ticks[0].as_u64().unwrap(), first, "{name}[0]");
            assert!(
                ticks
                    .windows(2)
                    .all(|w| w[1].as_u64().unwrap() > w[0].as_u64().unwrap()),
                "{name}: strictly increasing ticks {ticks:?}"
            );
            assert_eq!(ticks[1].as_u64().unwrap(), first + 4, "{name}[1]");
            if name == "sticky_oil_bomb" {
                assert_eq!(spec["grid_size"], 5.0);
                let tmpl = spec["grid_template"].as_array().unwrap();
                assert_eq!(tmpl.len(), 12);
                let total_bits: u32 = tmpl
                    .iter()
                    .map(|col| u32::try_from(col.as_u64().unwrap()).unwrap().count_ones())
                    .sum();
                assert_eq!(total_bits, 112);
            } else {
                assert!(spec.get("grid_size").is_none(), "{name}");
                assert!(spec.get("grid_template").is_none(), "{name}");
            }
        }
    }
}
