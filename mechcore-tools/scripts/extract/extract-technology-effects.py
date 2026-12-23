#!/usr/bin/env python3
"""Extract what a technology does to a fight (`technology_effects.json`).

`unit_techs.json` carries which technologies a unit may research and what
each costs. This carries the other half: the corrections one writes onto its
unit's numbers.

The fields are the ones `GameRiver.TechnologyData` answers
`ICommonMechDataChangeDataSource` with — the interface `OfficerData`,
`TechnologyData`, `EquipmentData` and `EnergyTowerSkillData` all implement,
which is why `officer_effects.json` has the same shape and why
`docs/rules/officer_effects.md`'s composition rule is this table's too.

**A technology's effect is a list indexed by rank.** `lifeChangeRate` and its
neighbours are `List<FPoint>` rather than one value, and Elite Marksman's
`+5` of range and `+0.25` of damage per rank arrive as nine ascending entries.
A technology whose effect does not grow carries a single entry.

The source is every list of `TechnologyGroupData` in `level0`, as
`scripts/build_data.py` reads the build's typed export; a subclass's row
(`BuffTechnologyData`, `SplashTechnologyData` and the rest) carries the same
fields. The technologies read are the ones `unit_techs.json` lists.

Every number the table states has to be in the technology's own English
description, as the build localizes it with its placeholders filled; and a
list that grows with rank has to be its first entry times the rank.

    python3 scripts/extract/extract-technology-effects.py [--build BUILD]
"""

import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build_data  # noqa: E402
from build_data import ONE, raw  # noqa: E402
import catalog_metadata  # noqa: E402
from buff_rows import SOURCE_CLIENT, SOURCE_CYCLE, SOURCE_OTHER, SOURCE_RANGE_ITEM, buff_fields, buff_row_data  # noqa: E402

OUT = catalog_metadata.extract_dir()
OUTPUT = OUT / "technology_effects.json"
UNIT_TECHS = OUT / "unit_techs.json"

# The effect lists this table carries, by the build's field. A
# `speedChangeValue` is a plain integer for the same reason an officer's is:
# the build keeps it in `DataSet.intDatas`.
LISTS = (
    ("life_rate", "lifeChangeRate"),
    ("damage_rate", "damageChangeRate"),
    ("speed_value", "speedChangeValue"),
    ("min_attack_range_value", "minAttackRangeChangeValue"),
    ("attack_range_value", "attackRangeChangeValue"),
    ("attack_range_rate", "attackRangeChangeRate"),
    ("attack_interval_value", "attackIntervalChangeValue"),
    ("attack_interval_rate", "attackIntervalChangeRate"),
    ("splash_range_value", "splashRangeChangeValue"),
    ("projectile_speed_value", "projectileSpeedChangeValue"),
    ("projectile_life_rate", "projectileLifeChangeRate"),
    ("exp_rate", "expChangeRate"),
)
# What a subclass's row answers its own interface with, by the build's field
# and the list of `TechnologyGroupData` whose rows carry it: a rank list, as
# the corrections are, written only on the rows of that list.
SUBCLASS_LISTS = (
    ("lifesteal_multiplier", "lifestealMultiplier", "lifestealTechnologies"),
    ("recovery_duration", "recoveryDuration", "autoRecoveryTechnologies"),
    ("recovery_life_rate", "recoveryLifeRate", "autoRecoveryTechnologies"),
    ("reduce_damage_value", "reduceDamageValue", "armorStrengthenTechnologyDatas"),
    ("air_damage_change_rate", "airDamageChangeRate", "searchTargetSpecificDatas"),
    ("ground_damage_change_rate", "groundDamageChangeRate", "searchTargetSpecificDatas"),
    ("air_damage_change_rate", "airDamageChangeRate", "damageIntensifyTechnologies"),
    ("ground_damage_change_rate", "groundDamageChangeRate", "damageIntensifyTechnologies"),
    ("splash_range", "range", "splashTechnologies"),
    ("fire_range", "range", "fireIntensifyTechnologies"),
    ("fire_life_time", "lifeTime", "fireIntensifyTechnologies"),
    ("repair_life", "life", "recoveryTechDatas"),
    ("kill_explosion_damage", "explosionDamage", "killExplosionTechDatas"),
    ("projectile_count_value", "countIncrease", "multiAttackTechnologies"),
    ("projectile_duration_value", "durationChangeValue", "multiAttackTechnologies"),
    ("projectile_random_range_value", "randomRangeChangeValue", "multiAttackTechnologies"),
    ("dead_line_value", "deadLineValue", "deadLineTechDatas"),
    ("share_distance", "distance", "damageShareTechnologies"),
    ("barrier_energy", "shieldValues", "advancedEnergyShieldTechnologies"),
    ("barrier_radius", "radius", "advancedEnergyShieldTechnologies"),
    ("burrow_amplify_damage_rate", "amplifyDamageRate", "burrowTechnologies"),
    ("burrow_relieve_distance", "relieveDistance", "burrowTechnologies"),
    ("dead_explosion_multiplier", "damageMultiplier", "deadExplosiveTechnologyDatas"),
    ("dead_explosion_range", "range", "deadExplosiveTechnologyDatas"),
    ("control_recovery_rate", "recoveryRate", "controllBeamLifeRecoveryTechnologies"),
    ("spawn_shield_radius", "shieldRadius", "spawnAdvancedShieldTechDatas"),
    ("spawn_shield_energy", "shieldValue", "spawnAdvancedShieldTechDatas"),
)
# The same for a field that is one value rather than a rank list.
SUBCLASS_SCALARS = (
    ("start_time", "startTime", "autoRecoveryTechnologies"),
    ("auto_recovery_state_type", "autoRecoveryStateType", "autoRecoveryTechnologies"),
    ("sweep_skill_id", "skillID", "sweepSkillIntensifyTechDatas"),
    ("sweep_width_value", "widthChangeValue", "sweepSkillIntensifyTechDatas"),
    ("sweep_length_value", "lengthChangeValue", "sweepSkillIntensifyTechDatas"),
    ("sweep_perpendicular", "isAttackDirectionPerpendicular", "sweepSkillIntensifyTechDatas"),
    ("sweep_reverse", "isReverse", "sweepSkillIntensifyTechDatas"),
    ("sweep_fixed_direction", "isDiableDirectionChange", "sweepSkillIntensifyTechDatas"),
    ("air_target_score_offset", "airTargetScoreOffset", "searchTargetSpecificDatas"),
    ("ground_target_score_offset", "groundTargetScoreOffset", "searchTargetSpecificDatas"),
    ("extra_skill_effect", "extraSkillEffect", "airAttackTechnologyDatas"),
    ("secondary_damage", "damage", "secondaryDamageIntensifyTechDatas"),
    ("secondary_splash_range", "splashRange", "secondaryDamageIntensifyTechDatas"),
    ("secondary_hits_main_target", "canMainTargetBeHit", "secondaryDamageIntensifyTechDatas"),
    ("secondary_buffed", "canBeAffectedByBuff", "secondaryDamageIntensifyTechDatas"),
    ("secondary_disables_technology", "canDisableTech", "secondaryDamageIntensifyTechDatas"),
    ("secondary_buff_id", "hitEMPBuffID", "secondaryDamageIntensifyTechDatas"),
    ("dead_line_ignores_shield", "ignoreEnergyShield", "deadLineTechDatas"),
    ("exit_time_rate", "exitTimeChangeRate", "moveAbilityAttackIntensifyTechDatas"),
    ("strike_trigger_count", "triggerCount", "moveAbilityAttackIntensifyTechDatas"),
    ("strike_damage_rate", "damageChangeRateInCondition", "moveAbilityAttackIntensifyTechDatas"),
    ("strike_splash_range", "splashRangeChange", "moveAbilityAttackIntensifyTechDatas"),
    ("strike_attack_point", "attackPointChange", "moveAbilityAttackIntensifyTechDatas"),
    ("range_item_time", "moveAbilityTimeType", "moveAbilityRangeItemTechDatas"),
    ("range_item_move_type", "moveAbilityType", "moveAbilityRangeItemTechDatas"),
    ("range_item_range", "rangeItemRange", "moveAbilityRangeItemTechDatas"),
    ("range_item_life_time", "lifeTime", "moveAbilityRangeItemTechDatas"),
    ("fog_attack_range_rate", "FogAttackRangeChangeRate", "moveAbilityRangeItemTechDatas"),
    ("reduce_damage_from_remote", "reduceDamageFromRemote", "moveAbilityRangeItemTechDatas"),
    ("group_purpose", "mechGroupPurpose", "damageShareTechnologies"),
    ("group_damage_rate", "floatRateValue", "damageShareTechnologies"),
    ("group_max_count", "maxCount", "damageShareTechnologies"),
    ("main_skill_effect", "mainSkillEffect", "wreckageRecoveryTechnologies"),
    ("extra_skill_effect", "extraSkillEffect", "wreckageRecoveryTechnologies"),
    ("main_skill_effect", "mainSkillEffect", "lifestealTechnologies"),
    ("extra_skill_effect", "extraSkillEffect", "lifestealTechnologies"),
    ("main_skill_effect", "mainSkillEffect", "damageShareTechnologies"),
    ("extra_skill_effect", "extraSkillEffect", "damageShareTechnologies"),
    ("reactive_armor_rate", "damageReduceRate", "reactiveArmorTechDatas"),
    ("reactive_armor_count", "damageReduceCount", "reactiveArmorTechDatas"),
    ("rvo_move_radius", "moveRadius", "rVORadiusChangeTechnologyTechDatas"),
    ("rvo_near_target_threshold", "nearTargetThreshold", "rVORadiusChangeTechnologyTechDatas"),
    ("clear_radius", "radius", "clearRangeItemTechDatas"),
    ("clear_range_item_types", "rangeItemTypes", "clearRangeItemTechDatas"),
    ("repair_max_life_rate", "maxLifeRate", "recoveryTechDatas"),
    ("repair_interval", "interval", "recoveryTechDatas"),
    ("repair_range", "range", "recoveryTechDatas"),
    ("repair_enemy", "canRecoverEnemy", "recoveryTechDatas"),
    ("repair_only_mech", "isOnlyRecoverMech", "recoveryTechDatas"),
    ("repair_air", "canRecoverAir", "recoveryTechDatas"),
    ("kill_explosion_range", "explosionRange", "killExplosionTechDatas"),
    ("kill_explosion_chains", "canExplosionTriggerExplosion", "killExplosionTechDatas"),
    ("kill_explosion_hits_allies", "canHitAlly", "killExplosionTechDatas"),
    ("kill_explosion_buffed", "canBeAffectedByBuff", "killExplosionTechDatas"),
    ("main_skill_effect", "mainSkillEffect", "killExplosionTechDatas"),
    ("extra_skill_effect", "extraSkillEffect", "killExplosionTechDatas"),
    ("burrow_enters_underground", "isEnterUnderGround", "burrowTechnologies"),
    ("fly_landing_duration", "landingDuration", "flyTechDatas"),
    ("main_skill_effect", "mainSkillEffect", "flyTechDatas"),
    ("extra_skill_effect", "extraSkillEffect", "flyTechDatas"),
    ("ignores_buff_effect", "useIgnoredBuffEffectType", "ignoreBuffEffectTechnologyDatas"),
    ("ignored_buff_effect", "buffEffectType", "ignoreBuffEffectTechnologyDatas"),
    ("search_target_type", "searchTargetType", "searchTargetModifyTechnologies"),
    ("dead_explosion_hits_allies", "enableFriendlyFire", "deadExplosiveTechnologyDatas"),
    ("dead_explosion_damage", "explosiveDamageCondition", "deadExplosiveTechnologyDatas"),
    ("additional_damage_rate", "additionalDamageByTargetLife", "additionalDamageTechDatas"),
    ("main_skill_effect", "mainSkillEffect", "additionalDamageTechDatas"),
    ("extra_skill_effect", "extraSkillEffect", "additionalDamageTechDatas"),
    ("main_skill_effect", "mainSkillEffect", "controllBeamLifeRecoveryTechnologies"),
    ("spawn_shield_attacks", "attackCount", "spawnAdvancedShieldTechDatas"),
    ("spawn_shield_attacks_increment", "attackCountIncrement", "spawnAdvancedShieldTechDatas"),
    ("spawn_shield_max", "maxTriggerTimes", "spawnAdvancedShieldTechDatas"),
    ("main_skill_effect", "mainSkillEffect", "spawnAdvancedShieldTechDatas"),
    ("extra_skill_effect", "extraSkillEffect", "spawnAdvancedShieldTechDatas"),
    ("melee_ammo", "ammoCount", "meleeModeTechData"),
    ("melee_extra_ammo", "extraAmmoCount", "meleeModeTechData"),
    ("melee_skill", "meleeSkillID", "meleeModeTechData"),
    ("melee_life_rate", "meleeModeLifeChangeRate", "meleeModeTechData"),
    ("melee_damage_rate", "meleeModeDamageChangeRate", "meleeModeTechData"),
    ("melee_speed_value", "meleeModeMoveSpeedChangeValue", "meleeModeTechData"),
    ("melee_recovers_life", "isRecoverLifeToMax", "meleeModeTechData"),
    ("melee_recovery_ignores_disable", "isRecoverLifeIgnoreDisableRecover", "meleeModeTechData"),
    ("cloak_delay", "delay", "moveAbilityDynamicTechDatas"),
    ("cloak_exit_delay", "delayExit", "moveAbilityDynamicTechDatas"),
    ("chain_select_range", "selectRange", "iterationHitDamageTechDatas"),
    ("chain_preferred_range", "preferredRange", "iterationHitDamageTechDatas"),
    ("chain_delay", "iterationDelay", "iterationHitDamageTechDatas"),
    ("chain_count", "iterationCount", "iterationHitDamageTechDatas"),
    ("chain_damage_rate", "damageModify", "iterationHitDamageTechDatas"),
    ("main_skill_effect", "mainSkillEffect", "iterationHitDamageTechDatas"),
    ("extra_skill_effect", "extraSkillEffect", "iterationHitDamageTechDatas"),
    ("extra_skill_effect", "extraSkillEffect", "controllBeamLifeRecoveryTechnologies"),
    ("main_skill_effect", "mainSkillEffect", "searchTargetModifyTechnologies"),
    ("extra_skill_effect", "extraSkillEffect", "searchTargetModifyTechnologies"),
)
# A field of one list's rows that is one rate, written only where it is set:
# an extra weapon's `allWeaponReduceDamageRate`, which
# `ExtraSkillProvider.EnableEffect` writes on the main skill as its
# `DamageReduceRateBase`.
SET_SCALARS = (
    ("all_weapon_reduce_damage_rate", "allWeaponReduceDamageRate", "extraWeaponTechnologies"),
)
# A flag every row carries, written only where it is set: whether the row
# turns its unit's skills' locking of their target over, which
# `SkillDataModifier.AddData` writes into each skill's
# `SkillDataChangeInt.IsLockTarget`.
FLAGS = (
    ("inverse_lock_target", "isInverseIsLockTarget"),
    ("ignore_electric_effect", "ignoreElectricEffect"),
)
# The lists whose rows say in `special` what they set beyond the fields
# this table carries: the plain one, and each subclass's the simulator reads.
IMPLEMENTED = ("technologyDatas", "lifestealTechnologies", "autoRecoveryTechnologies",
               "energyShieldTechnologies", "sweepSkillIntensifyTechDatas",
               "armorStrengthenTechnologyDatas", "searchTargetSpecificDatas",
               "airAttackTechnologyDatas", "damageIntensifyTechnologies",
               "secondaryDamageIntensifyTechDatas", "buffTechnologies",
               "interceptMissileTechnologyDatas", "splashTechnologies",
               "mobilityIntensifyTechnologies", "multiAttackTechnologies", "stealthTechData",
               "deadLineTechDatas", "moveAbilityAttackIntensifyTechDatas",
               "moveAbilityRangeItemTechDatas",
               "damageShareTechnologies", "advancedEnergyShieldTechnologies",
               "reactiveArmorTechDatas", "fireIntensifyTechnologies", "siegeModeTechDatas",
               "wreckageRecoveryTechnologies", "rebirthEffectTechologyDatas",
               "rVORadiusChangeTechnologyTechDatas", "clearRangeItemTechDatas",
               "recoveryTechDatas", "killExplosionTechDatas",
               "burrowTechnologies", "deadAcidRangeItemTechnologyDatas", "flyTechDatas",
               "ignoreBuffEffectTechnologyDatas", "searchTargetModifyTechnologies",
               "deadExplosiveTechnologyDatas", "additionalDamageTechDatas",
               "controllBeamLifeRecoveryTechnologies", "iterationHitDamageTechDatas",
               "moveAbilityDynamicTechDatas", "spawnAdvancedShieldTechDatas",
               "meleeModeTechData")
# The list whose `DeadAcidRangeItemTech` leaves an acid where its unit dies,
# and the fields its rows carry for it: whole metres of range
# (`GetRangeItemRange`), the rounds it stands (`GetRoundDuration`), and the
# buffDatas row it writes, under `dead_acid`.
DEAD_ACID = "deadAcidRangeItemTechnologyDatas"
DEAD_ACID_FIELDS = {"subEffectRange", "roundDuration", "buffID"}
# The list whose `BuffTech` adds a buff, and the fields its rows carry for
# `buff_lines` rather than as corrections.
BUFF = "buffTechnologies"
BUFF_SOURCE = {"buffID", "buffTechTrigger", "effectTargetTypes", "probability", "energyShieldDamage",
               "triggerRangeItemBuffId", *SOURCE_CYCLE, *SOURCE_OTHER, *SOURCE_CLIENT, *SOURCE_RANGE_ITEM}
# The list whose `InterceptMissileTech` makes its unit an interceptor, and
# what its rows answer `IInterceptData` with, by the field
# `contraptions.json`'s interceptor gives each and the build's: whole
# points, a count, a flag, or an FPoint raw integer.
INTERCEPT = "interceptMissileTechnologyDatas"
INTERCEPT_FIELDS = (
    ("attack", "attackNum"),
    ("range_max", "radiusRangeMax"),
    ("range_min", "radiusRangeMin"),
    ("prepare_time", "prepareTime"),
    ("interval", "interval"),
    ("cooling_time", "coolingTime"),
    ("rise_interval", "riseInterval"),
    ("decline", "decline"),
    ("lower_limit", "lowerLimit"),
    ("rise", "rise"),
    ("judgment_probability", "judgmentProbability"),
    ("weapon_count", "weaponCount"),
    ("preemptive", "isPreemptive"),
)
# The list whose `SupportUnitTech` runs a production line, as a production
# line item's `SupportUnitEquipment` does, and what its rows answer
# `ISupportDataSource` with, by the field this table gives each and the
# build's: a count, an enum, a flag, or an FPoint raw integer.
SUPPORT = "supportUnitTechnologies"
SUPPORT_FIELDS = (
    ("support_unit_id", "unitID"),
    ("unit_level", "unitLevel"),
    ("max_batch", "maxBatch"),
    ("max_alive", "maxCount"),
    ("create_count_per_time", "createCountPerTime"),
    ("start_time", "startTime"),
    ("appear_type", "appearType"),
    ("product_time", "productTime"),
    ("max_create_count", "maxCreateCount"),
    ("create_duration", "createDuration"),
    ("position_space", "positionSpace"),
    ("unit_life_rate", "unitLifeChangerate"),
    ("unit_damage_rate", "unitDamageChangeRate"),
    ("unit_attack_range_value", "unitAttackRangeChangeValue"),
    ("intensify_mode", "intensifyMode"),
    ("inherit_technology", "inheritTechnologyEffect"),
)
# The list whose `DeadSummonTech` summons units where its unit dies, and what
# its rows answer `IDeadSummon` with: the unit type, how many by the unit's
# level, and the `DynamicMechLevel` they take.
DEAD_SUMMON = "deadSummonTechnologies"
DEAD_SUMMON_FIELDS = (
    ("unit_id", "unitID"),
    ("unit_count", "unitCount"),
    ("unit_level", "unitLevel"),
)
# The list whose `MoveAbilitySummonTech` makes units as its unit's move ability
# reaches a time, and what its rows answer `IMoveAbilitySummon` and
# `ISupportDataSource` with.
MOVE_SUMMON = "moveAbilitySummonTechDatas"
MOVE_SUMMON_FIELDS = (
    ("summon_time", "moveAbilityTimeType"),
    ("support_unit_id", "unitID"),
    ("unit_level", "unitLevel"),
    ("max_batch", "maxBatch"),
    ("max_alive", "maxCount"),
    ("create_count_per_time", "createCountPerTime"),
    ("start_time", "startTime"),
    ("appear_type", "appearType"),
    ("product_time", "productTime"),
    ("create_duration", "createDuration"),
)
# The list whose `StealthTech` puts its unit in stealth once its life first
# falls to a share of its maximum, and what its rows answer
# `IStealthTechDataSource` with: that share and the seconds it lasts, each an
# FPoint raw integer.
STEALTH = "stealthTechData"
STEALTH_FIELDS = (
    ("trigger_life_rate", "triggerConditionValue"),
    ("duration", "duration"),
)
# The list whose `DamageShareTech` is an `IMechGroupSource`, and the field its
# rows carry that only the client reads: the link's effect between members.
MECH_GROUP = "damageShareTechnologies"
MECH_GROUP_CLIENT = {"effectName"}
# The list whose `SiegeModeTech` digs its unit in as the fight starts, and what
# its rows answer `ISiegeModeEffectDataSource` with, each an FPoint raw
# integer: the rates and values it writes on its unit's main skill and the
# rate on its unit's life while it is dug in, the seconds with no enemy in
# range after which it leaves, and the seconds before it moves again. The
# rate on its move speed no fight reads: the stopped motion holds the unit.
SIEGE = "siegeModeTechDatas"
SIEGE_FIELDS = (
    ("life_rate", "siegeModeLifeChangeRate"),
    ("attack_interval_rate", "siegeModeAttackIntevalChangeRate"),
    ("attack_interval_value", "siegeModeAttackIntevalChangeValue"),
    ("damage_rate", "siegeModeDamageChangeRate"),
    ("attack_range_value", "siegeModeAttackRangeChangeValue"),
    ("attack_range_rate", "siegeModeAttackRangeChangeRate"),
    ("splash_range_value", "siegeModeSplashRangeChangeValue"),
    ("projectile_speed_value", "siegeModeProjectileSpeedChangeValue"),
    ("duration", "siegeModeDuration"),
    ("animation_delay", "animationDelay"),
)
SIEGE_CLIENT = {"siegeModeMoveSpeedChangeRate"}
# The list whose `WreckageRecoveryTech` heals its unit as an enemy it struck
# dies, and what its rows answer `IWreckageRecovery` with: the FPoint seconds
# a strike counts, and the whole metres within which the unit must stand, by
# the dying unit's level.
WRECKAGE = "wreckageRecoveryTechnologies"
WRECKAGE_FIELDS = {"time", "distance"}
# The list whose `RebirthTech` brings its unit back after it dies, and what its
# rows answer `IRebirthData` with: the whole seconds the unit waits, the times
# a fight brings it back, the seconds it spends rising, the unit it rises as,
# and, for a pilot that follows an ally, how that pilot flies.
REBIRTH = "rebirthEffectTechologyDatas"
REBIRTH_FIELDS = (
    ("cost_time", "rebirthCostTime"),
    ("count", "rebirthCount"),
    ("rebirthing_time", "rebirthingTime"),
    ("unit_id", "mechId"),
    ("unit_count", "mechNum"),
    ("follow_others", "isFollowOthers"),
    ("interval_x", "intervalX"),
    ("interval_z", "intervalZ"),
    ("interval_from_mech_center_z", "intervalFromMechCenterZ"),
    ("random_offset_range", "randomOffsetRange"),
    ("follow_start_offset_range", "followStartPosOffsetRange"),
    ("transfer_distance_min", "transferDistanceMin"),
    ("speed_in_transfer", "speedInTransfer2"),
    ("per_r", "perR"),
    ("follow_rate", "followRate"),
    ("follow_rotate_rate", "followRotateRate"),
)
# The list of `TechnologyGroupData` a plain technology comes from. A row of any
# other list is a subclass (`BuffTechnologyData`, `SplashTechnologyData` and
# the rest) that does something beyond its unit's numbers.
PLAIN = "technologyDatas"
# The fields every row carries that say nothing a fight reads beyond its
# numbers: identity, text, cost, and which of the unit's skills the numbers
# reach.
DESCRIPTIVE = {
    "id", "name", "isTestData", "iconName", "description", "descParams", "story",
    "limitedScene", "supply", "previousTechID", "activeLevel", "unlockCost",
    "mainSkillEffect", "extraSkillEffect", "extraSkillNumericalEffect",
}
RATES = {"life_rate", "damage_rate", "attack_range_rate", "attack_interval_rate", "projectile_life_rate", "exp_rate",
         "lifesteal_multiplier", "recovery_life_rate", "air_damage_change_rate", "ground_damage_change_rate"}
INTEGERS = {"speed_value", "min_attack_range_value", "reduce_damage_value", "projectile_count_value",
            "dead_line_value", "barrier_energy", "barrier_radius", "repair_life",
            "kill_explosion_damage", "spawn_shield_energy"}


def rows_by_id() -> dict[int, dict]:
    """Every technology row of every list, by id."""
    rows = {}
    for kind, table in build_data.level0("TechnologyGroupData").items():
        if isinstance(table, list):
            for row in table:
                effect = {"id": row["id"], "name": row.get("name"), "row": row, "kind": kind}
                for field, source in LISTS:
                    effect[field] = [raw(value) for value in row.get(source) or []]
                for field, source, owner in SUBCLASS_LISTS:
                    if kind == owner:
                        effect[field] = [raw(value) for value in row[source]]
                for field, source, owner in SUBCLASS_SCALARS + SET_SCALARS:
                    if kind == owner:
                        effect[field] = raw(row.get(source, 0))
                for field, source in FLAGS:
                    effect[field] = bool(row.get(source))
                rows[row["id"]] = effect
    return rows


def special(row: dict) -> list[str]:
    """The fields of a plain technology's row that are set and are neither a
    number this table carries nor descriptive: what it does beyond numbers."""
    numeric = ({source for _, source in LISTS} | {source for _, source, _ in SUBCLASS_LISTS}
               | {source for _, source, _ in SUBCLASS_SCALARS + SET_SCALARS}
               | {source for _, source in FLAGS})
    source = (BUFF_SOURCE if row["kind"] == BUFF
              else {field for _, field in INTERCEPT_FIELDS} if row["kind"] == INTERCEPT
              else {field for _, field in STEALTH_FIELDS} if row["kind"] == STEALTH
              else MECH_GROUP_CLIENT if row["kind"] == MECH_GROUP
              else {field for _, field in SIEGE_FIELDS} | SIEGE_CLIENT if row["kind"] == SIEGE
              else WRECKAGE_FIELDS if row["kind"] == WRECKAGE
              else {field for _, field in REBIRTH_FIELDS} if row["kind"] == REBIRTH
              else DEAD_ACID_FIELDS if row["kind"] == DEAD_ACID
              else {"buffID"} if row["kind"] == "moveAbilityRangeItemTechDatas"
              else set())
    return sorted(
        field
        for field, value in row["row"].items()
        if field not in numeric | DESCRIPTIVE | source
        and raw(value) not in (0, False, "", None, [], {})
    )


def described(row: dict) -> str | None:
    """A technology's English description, from whichever technology table localizes it."""
    for term in build_data._terms():
        match = re.fullmatch(r"ConfigData/(\w+)/description_(\d+)", term)
        if match and int(match.group(2)) == row["id"] and (
                "Tech" in match.group(1) or match.group(1) in ("SearchTargetSpecificData", "BurrowData")):
            return build_data.description(match.group(1), row)
    return None


def technologies() -> dict[int, str]:
    """Every technology in the staged unit_techs.json and the unit that owns it."""
    return {
        tech["id"]: unit["type"]
        for unit in catalog_metadata.load_staging(UNIT_TECHS)["units"]
        for tech in unit["technologies"]
    }


def crosscheck(rows: dict[int, dict]) -> tuple[int, int, list[str]]:
    """Two ways a misparse would have to survive to reach the table.

    **Every number this table states has to be in the technology's description.**
    The check runs in this direction rather than the officers' because a
    technology's text states effects this table does not carry: a
    damage rate against aerial units, damage received, a bombardment it
    summons. Those are its skill's, not its unit's, and they live in the skill
    the technology points at with `targetSkillID`.

    **Every rank list has to be its first entry times the rank.** A technology
    that grows stores one value per rank rather than a multiplier, and the
    build rounds each of them on its own, so this allows two raw units of
    drift and nothing more. Garbage read off the wrong offset is not
    arithmetic.
    """
    stated_by_text = {
        "life_rate",
        "damage_rate",
        "attack_range_value",
        "attack_range_rate",
        "attack_interval_value",
        "attack_interval_rate",
        "speed_value",
        "splash_range_value",
    }

    def claim(field: str, raw: int) -> str:
        if field in INTEGERS:
            return f"{abs(raw)}"
        value = abs(raw) / ONE
        return f"{round(value * 100)}" if field in RATES else f"{value:g}"

    checked, disagreed = 0, []
    for identifier, row in sorted(rows.items()):
        for field, _ in LISTS:
            values = row[field]
            if len(values) < 2 or not any(values):
                continue
            for rank, value in enumerate(values):
                grown = round(values[0] / ONE * (rank + 1) * ONE)
                if abs(value - grown) > 2:
                    disagreed.append(
                        f"technology {identifier} ({row.get('name')}) {field} rank"
                        f" {rank + 1} is {value}, and its first entry times the"
                        f" rank is {grown}"
                    )
                    break

        text = described(row["row"])
        if not text:
            continue
        numbers = set(re.findall(r"\d+(?:\.\d+)?", text))
        claims = {
            claim(field, next(value for value in row[field] if value))
            for field, _ in LISTS
            if field in stated_by_text and any(row[field])
        }
        if not claims:
            continue
        checked += 1
        if not claims <= numbers:
            disagreed.append(
                f"technology {identifier} ({row.get('name')}) states"
                f" {sorted(claims - numbers)}, which its effect text does not"
            )
    return checked, len(rows), disagreed


def main() -> int:
    build_data.arguments(__doc__)
    owners = technologies()
    every = rows_by_id()
    rows = {}
    for identifier, unit in sorted(owners.items()):
        if identifier not in every:
            print(f"error: technology {identifier} is not in the build", file=sys.stderr)
            return 1
        rows[identifier] = dict(every[identifier], unit=unit)

    checked, _parsed, disagreed = crosscheck(rows)
    for problem in disagreed:
        print(f"error: {problem}", file=sys.stderr)
    if disagreed:
        return 1

    entries = []
    plain = 0
    buffs = {buff["id"]: buff for buff in build_data.container()["buffDatas"]}
    for identifier, row in sorted(rows.items()):
        held = [
            (field, row[field])
            for field, _ in LISTS
            if any(value != 0 for value in row.get(field, []))
        ]
        entry = {"id": identifier}
        if row.get("name"):
            entry["name"] = row["name"]
        entry["unit"] = row["unit"]
        entry["kind"] = row["kind"]
        # A plain row, and a subclass's whose mechanism the simulator reads,
        # name what else they set, which the simulator refuses.
        extra = special(row) if row["kind"] in IMPLEMENTED else []
        if extra:
            entry["special"] = extra
        elif row["kind"] == PLAIN:
            plain += 1
        held += [
            (field, row[field])
            for field, _, owner in SUBCLASS_LISTS
            if row["kind"] == owner and row[field]
        ]
        for field, _, owner in SUBCLASS_SCALARS:
            if row["kind"] == owner:
                entry[field] = row[field]
        for field, _ in FLAGS:
            if row[field]:
                entry[field] = True
        for field, _, owner in SET_SCALARS:
            if row["kind"] == owner and row[field]:
                entry[field] = row[field]
        if row["kind"] == BUFF:
            entry.update(buff_fields(row["row"], buffs))
        if row["kind"] == "secondaryDamageIntensifyTechDatas" and row["row"].get("hitEMPBuffID"):
            entry["buff"] = buff_row_data(buffs[row["row"]["hitEMPBuffID"]])
        if row["kind"] == "moveAbilityRangeItemTechDatas" and row["row"].get("buffID"):
            entry["buff"] = buff_row_data(buffs[row["row"]["buffID"]])
        if row["kind"] == DEAD_ACID:
            source = row["row"]
            entry["dead_acid"] = {
                "range": source["subEffectRange"],
                "rounds": source["roundDuration"],
                "buff": buff_row_data(buffs[source["buffID"]]),
            }
        if row["kind"] == INTERCEPT:
            entry["intercept"] = {
                field: value["m_rawValue"] if isinstance(value, dict) else value
                for field, source in INTERCEPT_FIELDS
                for value in [row["row"][source]]
            }
        if row["kind"] == STEALTH:
            entry["stealth"] = {
                field: row["row"][source]["m_rawValue"]
                for field, source in STEALTH_FIELDS
            }
        if row["kind"] == WRECKAGE:
            entry["wreckage"] = {
                "time": row["row"]["time"]["m_rawValue"],
                "distance": list(row["row"]["distance"]),
            }
        if row["kind"] == REBIRTH:
            rebirth = {}
            for field, source in REBIRTH_FIELDS:
                value = row["row"][source]
                if isinstance(value, dict) and "m_rawValue" in value:
                    rebirth[field] = value["m_rawValue"]
                elif isinstance(value, dict):
                    rebirth[field] = [value[axis]["m_rawValue"] for axis in "xyz"]
                else:
                    rebirth[field] = value
            entry["rebirth"] = rebirth
        if row["kind"] == SIEGE:
            entry["siege_mode"] = {
                field: row["row"][source]["m_rawValue"]
                for field, source in SIEGE_FIELDS
            }
        if row["kind"] == DEAD_SUMMON:
            entry["dead_summon"] = {
                field: row["row"][source]
                for field, source in DEAD_SUMMON_FIELDS
            }
        if row["kind"] in (SUPPORT, MOVE_SUMMON):
            block, fields = ("production", SUPPORT_FIELDS) if row["kind"] == SUPPORT else ("move_summon", MOVE_SUMMON_FIELDS)
            data = {}
            for field, source in fields:
                value = row["row"][source]
                data[field] = value["m_rawValue"] if isinstance(value, dict) else value
            data["positions"] = [
                {"x": p["x"]["m_rawValue"], "z": p["y"]["m_rawValue"]}
                for p in row["row"]["positions"]
            ]
            entry[block] = data
        for field, values in held:
            entry[field] = values
        entries.append(entry)

    catalog_metadata.write_staging(OUTPUT, {
        "schema": "mechcore.technology_effects",
        "technologies": entries,
    })
    print(
        f"{len(entries)} technologies, {plain} of them plain ->"
        f" {OUTPUT}; every number {checked} of them state"
        f" is in their own description, and every rank list is its first entry"
        f" times the rank"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
