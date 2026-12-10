"""The buff a buff source adds, as `config/` writes it for every kind of source.

A `BuffEquipment` and a `BuffTech` are both an `IEffectBuffDataSource`, which
`BuffEffectProvider` reads the same way whatever owns it: what triggers the
buff (`buffTechTrigger`), whom it reaches (`effectTargetTypes`), how likely,
how its `BuffCycleController` finds and times its targets (`buff_cycle`, the
fields set of those), and the `buffDatas` row it adds. `extract-equipment-effects.py` and
`extract-technology-effects.py` both write them through `buff_lines`.
"""

import build_data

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
# The ones that are Q32.32 raw values, read beside them as a decimal.
BUFF_RATES = {"amplifyDamageRate", "damageChangeRate", "speedChangeRate", "maxLifeChangeRate",
              "stepTime", "buffEffectAdditiveConditionParam", "attackRangeChangeRate",
              "lifeChangeRate"}
BUFF_DESCRIPTIVE = {"id", "name", "isTestData", "duration", "effectType"}


def raw(value):
    return value["m_rawValue"] if isinstance(value, dict) else value


def reading(value):
    text = f"{value / (1 << 32):+.4f}".rstrip("0").rstrip(".")
    return f"  # {text}"


def set_fields(row, fields):
    return [field for field in fields if raw(row.get(field)) not in (0, False, None, "", [], {})]


def buff_lines(row, buffs, indent="    "):
    """A buff source's trigger and the buffDatas row it adds."""
    lines = [
        f"{indent}buff_trigger: {row['buffTechTrigger']}",
        f"{indent}buff_targets: [{', '.join(map(str, row['effectTargetTypes']))}]",
        f"{indent}probability: {raw(row['probability'])}{reading(raw(row['probability']))}",
    ]
    cycle = set_fields(row, SOURCE_CYCLE)
    if cycle:
        lines.append(f"{indent}buff_cycle:")
        for field in cycle:
            value = raw(row[field])
            if isinstance(value, bool):
                lines.append(f"{indent}  {SOURCE_CYCLE[field]}: {str(value).lower()}")
            elif field in SOURCE_CYCLE_RATES:
                lines.append(f"{indent}  {SOURCE_CYCLE[field]}: {value}{reading(value)}")
            else:
                lines.append(f"{indent}  {SOURCE_CYCLE[field]}: {value}")
    special = set_fields(row, SOURCE_OTHER)
    if special:
        lines.append(f"{indent}buff_special: [{', '.join(special)}]")
    if row.get("triggerRangeItemBuffId"):
        lines.append(f"{indent}buff_range_item:")
        for field, name in SOURCE_RANGE_ITEM.items():
            value = raw(row[field])
            lines.append(f"{indent}  {name}: {value}{reading(value) if field == 'triggerLifeTime' else ''}")
        lines += buff_row_lines(buffs[row["triggerRangeItemBuffId"]], f"{indent}  ")
    return lines + buff_row_lines(buffs[row["buffID"]], indent)


def buff_row_lines(buff, indent):
    """A buffDatas row, under `buff`."""
    lines = [
        f"{indent}buff:",
        f"{indent}  id: {buff['id']}",
        *build_data.name_lines(buff, f"{indent}  "),
        f"{indent}  duration: {raw(buff['duration'])}{reading(raw(buff['duration']))}",
    ]
    for field, name in BUFF_READ.items():
        value = raw(buff[field])
        if isinstance(value, bool):
            lines.append(f"{indent}  {name}: {str(value).lower()}")
        elif field in BUFF_RATES:
            lines.append(f"{indent}  {name}: {value}{reading(value) if value else ''}")
        else:
            lines.append(f"{indent}  {name}: {value}")
    for field, name in BUFF_OPTIONAL_RATES.items():
        value = raw(buff.get(field, 0))
        if value:
            lines.append(f"{indent}  {name}: {value}{reading(value)}")
    special = set_fields(
        buff,
        [field for field in buff if field not in BUFF_READ and field not in BUFF_OPTIONAL_RATES and field not in BUFF_DESCRIPTIVE],
    )
    if special:
        lines.append(f"{indent}  special: [{', '.join(special)}]")
    return lines
