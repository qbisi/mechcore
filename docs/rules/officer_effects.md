# 军官战斗修正（Officer Effects）

军官（及链式蓝图附带的 `officer_effect`）在开战前向目标单位写入属性修正；经济类效果见 [reinforce_items.md](reinforce_items.md) 与 [officers.md](officers.md)，数值表位于 [`catalogs/officers.json`](../../catalogs/README.md)。`Officer.AddData` 与科技、装备、能量塔技能共享同一套 `ICommonMechDataChangeDataSource` 写入器（`MechDataModifer.TryAddCommonData` / `AddData` 与 `SkillDataModifier.AddData`），以自身作为 `IDataModifier` 标记来源（架构见 [fight_architecture.md](fight_architecture.md)）。

## 数值编码与通道分配

| 类型 | 编码 | 落地通道 |
| --- | --- | --- |
| `*_rate` | Q32.32 原始整数 `FPoint`（如 `1288490188 ≈ +0.3`） | 技能：`damage_rate`、`attack_range_rate`、`attack_interval_rate`；单位：`life_rate`、移速比率 |
| `*_value` | 对应单位的 `FPoint`（如射程米数） | 技能或单位 `DataSet.floatDatas`（先于比率加在基值上，跨来源累加） |
| `speed_value`、`extra_life` | 普通整数（`DataIntGroup` 全 `Int32` 求和） | 单位 `DataSet.intDatas`（如 `+3` 即 `+3 m/s`） |

## 修正组合规则

```text
(base + Σ value) × (1 + Σ enhance) × Π (1 − impair)
```

- **正向增强累加，负向减益连乘**：减益不是负向增强（例如 `0.11` 与 `0.2` 减益组合为 `0.89 × 0.8 = 0.712`，而非 `1 − 0.31`）。
- **血量分步截断**：`FightMech.CalculateMaxLife` 先用 Q32.32 `FPoint` 计算 `base × (1 + Σ enhance)` 并截断，再乘 `Π (1 − impair)`，最终转整数时向零截断一次（先合并两系数再乘会导致 1 点偏差）。
- **击杀叠伤（`damage_rate_by_kill_count`）**：如 Berserk Rhino（`+0.1`，原始值 `429496729`）写入技能 `DataSet`；每当曾命中过的目标死亡且自身存活（不限最后一击），击杀计数 +1 并累加到技能伤害增强中：`damage = base × (1 + damage_rate + buff_rate + kills × per_kill_rate) × remaining`。战斗结束清空计数；已决胜负排空期中，仍持锁定的技能在首次非战斗更新即退出并清零计数，已冷却技能留至最终退出清空。

## 作用单位筛选

| `mech_type` | 单位列表 | 含义 |
| ---: | --- | --- |
| `10` | 显式列出 | 指定单位 |
| `0` | 空 | 全部单位（如 Advanced Offensive Tactics，可持有两份） |
| `1` | 空中单位列表 | 空中单位 |
| `4` | 空 | 远程单位（`UnitEffectTargetType.Ranged`，由主技能 `!SkillData.isMeleeAttack` 判定；近战 `3` 相反，标准单位仅 Rhino 与 Crawler 为近战） |
| `11` | 空 | 非单位修正，作用于护盾/地雷/行军时间 |

## 非单位专项字段

- `energy_shield_rate`：战场护盾能量倍率（Advanced Shield Device `+0.4`，见 [contraptions.md](contraptions.md#军官加成)）；
- `land_mine_rate`：哨兵导弹伤害倍率（Advanced Missile Device `+2`，见 [contraptions.md](contraptions.md#军官加成)）；
- `super_deployment_time_rate`：侧翼行军时间倍率（Quick Teleport `-0.5`，见 [super_deployment.md](super_deployment.md)）；
- `exp_rate`：经验获取倍率，写入单位卡牌而非单位自身（见 [unit_experience.md](unit_experience.md#军官与科技的经验倍率)）。

## 锚点

- 军官叠加层写入与聚合容器：`Officer.AddData`、`MechDataModifer.TryAddCommonData`、`MechDataModifer.AddData`、`SkillDataModifier.AddData`、`DataSet.floatDatas`、`DataSet.intDatas`、`DataSet.floatRateDatas`、`AdditiveDataFloat.Refresh`、`MultiplicativeDataFloat.Refresh`、`DataIntGroup.Refresh`、`DataIntSingleMax.Refresh`、`DataIntSingleMin.Refresh`
- 击杀叠伤与退出清零：`SkillDataChangeFloatRate.DamageRateByKillCount`、`DamageProperty.CalculateDamage`、`DamageCalculator.killCount`、`DamageCalculator.AddKillCount`、`DamageCalculator.Clear`、`FightCoreSystem.OnActorHitted`、`FightCoreSystem.AddAttackData`、`FightController.OnActorHitted`、`FightMech.AddKillCount`、`FightSkill.AddKillCount`、`FightSkill.ExitFight`、`SkillManager.Update`
- 目标筛选与卡牌经验率：`UnitUtility.IsEffectTarget`、`UnitEffectTargetType.Ranged`、`SkillData.isMeleeAttack`、`OfficerData.expChangeRate`、`OfficerData.get_ExpChangeRate`、`OfficerData.GetExpChangeRate`

## 未确立

- “加法数值先于比率乘算”尚未有不依赖真机的独立夹具覆盖；多技能单位除主技能外哪些子技能接收军官修正未全量枚举；攻击间隔跨通道同时修正的组合算术尚未闭环。
