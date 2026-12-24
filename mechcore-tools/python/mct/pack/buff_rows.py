"""The buff a buff source adds, shared across staging extractors.

A `BuffEquipment` and a `BuffTech` are both an `IEffectBuffDataSource`, which
`BuffEffectProvider` reads the same way whatever owns it: what triggers the
buff (`buffTechTrigger`), whom it reaches (`effectTargetTypes`), how likely,
how its `BuffCycleController` finds and times its targets (`buff_cycle`, the
fields set of those), and the `buffDatas` row it adds. `extract-equipment-effects.py` and
`extract-technology-effects.py` both write them through `buff_fields`.
"""

from ..build_data import raw

# The fields of a source its `BuffCycleController` reads, written under
# `buff_cycle` when set; `max` and the times are Q32.32.
SOURCE_CYCLE = {
    "max": "range", "intervalTime": "interval", "delayTime": "delay",
    "targetFlyType": "fly_type", "targetDamageDistanceType": "distance_type",
    "buffTargetUpdateModel": "update_model",
    "isDistanceCalculateTargetRadius": "target_radius",
    "isDistanceCalculateSelfRadius": "self_radius",
}
SOURCE_CYCLE_RATES = {"max", "intervalTime", "delayTime"}
# The fields of a source only the client reads: the effect it shows
# (`ResourceManager.CreateBuffTechEffect` through `GetEffectName`) and whether
# that follows its unit. Neither is written.
SOURCE_CLIENT = ("effectName", "isEffectFollow")
# The fields of a source's `BuffRangeItem`, which its constructor makes when
# `triggerRangeItemBuffId` is set and a hit leaves where it lands: written
# under `buff_range_item` with the buffDatas row it names; `triggerLifeTime`
# is Q32.32 seconds and `triggerRangeItemRange` whole metres.
SOURCE_RANGE_ITEM = {
    "triggerRangeItemType": "kind", "triggerRangeItemRange": "range",
    "triggerLifeTime": "life", "triggerRoundDuration": "rounds",
}
# The rest of a source's fields, any of which set is named in `buff_special`.
SOURCE_OTHER = ("energyShieldDamageMultiplier", "min")
# The fields of the buffDatas row a source names that the simulator reads;
# any other set is named in the buff's `special`.
BUFF_READ = {
    "buffDivide": "divide", "isAdditiveMode": "additive", "debuff": "debuff",
    "invincible": "invincible", "disableTechnology": "disable_technology",
    "amplifyDamageRate": "amplify_damage_rate", "damageChangeRate": "damage_rate",
    "speedChangeRate": "speed_rate", "attackRangeChangeValue": "attack_range_value",
    "attackRangeChangeRate": "attack_range_rate",
    "maxLifeChangeRate": "max_life_rate", "stepTime": "step_time",
    "isAdditiveEffect": "additive_effect",
    "buffEffectAdditiveCondition": "additive_condition",
    "buffEffectAdditiveConditionParam": "additive_condition_param",
    "maxAdditiveStack": "max_additive_stack",
    "isClearSelfBuffWhenDisableTech": "clear_when_technologies_disabled",
    "summonUnitID": "summon_unit", "isSummonUnitLevelInherit": "summon_level_inherit",
    "lifeChangeRate": "life_change_rate", "disableRecover": "disable_recover",
    "buffEffectAdditiveResetCondition": "additive_reset_condition",
}
# Optional rate fields emitted only when non-zero (keeps pre-2.1 rows unchanged).
BUFF_OPTIONAL_RATES = {
    "extraAttackRangeChangeRate": "extra_attack_range_rate",
}
# Optional list fields emitted only when non-empty.
BUFF_OPTIONAL_LISTS = {
    "excludeMechIDs": "exclude_mechs",
}
# The ones that are Q32.32 raw values, read beside them as a decimal.
BUFF_RATES = {"amplifyDamageRate", "damageChangeRate", "speedChangeRate", "maxLifeChangeRate",
              "stepTime", "buffEffectAdditiveConditionParam", "attackRangeChangeRate",
              "lifeChangeRate"}
BUFF_DESCRIPTIVE = {"id", "name", "isTestData", "duration", "effectType"}


def set_fields(row, fields):
    return [field for field in fields if raw(row.get(field)) not in (0, False, None, "", [], {})]


def buff_fields(row, buffs):
    """A buff source's trigger and the buffDatas row it adds."""
    out = {
        "buff_trigger": row["buffTechTrigger"],
        "buff_targets": list(row["effectTargetTypes"]),
        "probability": raw(row["probability"]),
    }
    cycle = set_fields(row, SOURCE_CYCLE)
    if cycle:
        out["buff_cycle"] = {SOURCE_CYCLE[field]: raw(row[field]) for field in cycle}
    special = set_fields(row, SOURCE_OTHER)
    if special:
        out["buff_special"] = special
    if row.get("triggerRangeItemBuffId"):
        out["buff_range_item"] = {
            **{name: raw(row[field]) for field, name in SOURCE_RANGE_ITEM.items()},
            "buff": buff_row_data(buffs[row["triggerRangeItemBuffId"]]),
        }
    out["buff"] = buff_row_data(buffs[row["buffID"]])
    return out


def buff_row_data(buff):
    """A buffDatas row, under `buff`."""
    entry = {"id": buff["id"]}
    if buff.get("name"):
        entry["name"] = buff["name"]
    entry["duration"] = raw(buff["duration"])
    for field, name in BUFF_READ.items():
        entry[name] = raw(buff[field])
    for field, name in BUFF_OPTIONAL_RATES.items():
        value = raw(buff.get(field, 0))
        if value:
            entry[name] = value
    for field, name in BUFF_OPTIONAL_LISTS.items():
        value = list(buff.get(field) or [])
        if value:
            entry[name] = value
    special = set_fields(
        buff,
        [field for field in buff if field not in BUFF_READ and field not in BUFF_OPTIONAL_RATES and field not in BUFF_OPTIONAL_LISTS and field not in BUFF_DESCRIPTIVE],
    )
    if special:
        entry["special"] = special
    return entry
