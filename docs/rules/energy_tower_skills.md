# 能量塔技能（Energy Tower Skills）

能量塔技能在部署期激活，其中仅两项影响战斗（其余三项仅作用于经济或商店次数，见 [`catalogs/energy_tower_skills.json`](../../catalogs/README.md)）：

| 技能 | 目标类型 | 字段 | 数值 |
| --- | --- | --- | --- |
| Enhanced Range（`5`） | `Ranged` | `attack_range_value` | `+15 m` |
| High Mobility（`6`） | `All` | `speed_value` | `+3` |

## 生效机制与边界

- **筛选条件**：`EnergyTowerManager.RecordSkillEffect` 仅在 `IsCommonEffect` 为真（即 `speedChangeValue` 或 `attackRangeChangeValue` 非零）时将其注册为战斗效果。
- **写入路径**：对卡池中满足 `UnitUtility.IsEffectTarget`（同 [军官目标筛选](officer_effects.md#作用单位筛选)）的每种单位卡牌，经 `BattleSystem.RecordFightEffect` → `FightEffectSystem.AddProviderDataSource` 注册；构图时通过 `EnergyTowerSkill.AddData` 复用军官通道写入——移速写入单位 `DataSet` 整数槽，射程写入该单位**全部技能槽**（含 Wraith 四槽等）的 `DataSet` 数值槽（先加于基值再乘比率）。
- **覆盖实体**：召唤单位与侧翼行军单位（自首帧起）均可获得己方已注册的塔技能；建筑与能量塔查询 `TeamFightEffectManager` 建筑分支，**不受**能量塔技能影响（炮台射程不变）。
- **持续时间**：仅生效一回合；下回合部署开始时 `EnergyTowerSystem.OnEnterDeploymentAfter` 调用 `EnergyTowerManager.Refresh` 清除。目标筛选超出已支持枚举时按名拒绝。

## 锚点

- 战斗效果筛选与注册：`EnergyTowerManager.RecordSkillEffect`、`BattleSystem.RecordFightEffect`、`FightEffectSystem.AddProviderDataSource`、`EnergyTowerSkillData.speedChangeValue`、`EnergyTowerSkillData.attackRangeChangeValue`
- 属性写入与回合清除：`EnergyTowerSkill.AddData`、`MechDataModifer.TryAddCommonData`、`SkillDataModifier.AddData`、`UnitUtility.IsEffectTarget`、`EnergyTowerSystem.OnEnterDeploymentAfter`、`EnergyTowerManager.Refresh`

## 未确立

- 能量塔技能与军官同时修正同一数值时的叠加关系仅由共享写入器推导，尚无专项实机验证。
