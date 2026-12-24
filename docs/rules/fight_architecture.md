# 原生战斗架构（Fight Architecture）

目标构建的战斗内核由模块管理器驱动的一组 `FightModule` 构成；所有单位数值修改均通过带来源标记的叠加层或独立增益通道完成，不改写共享基线描述。本规则记录原生模块体系、帧推进序、对象模型与属性通道的实证结构，与中性的引擎契约 [docs/spec/simulation/architecture.md](../spec/simulation/architecture.md) 分离。

## 原生结构总览

```text
              IMatch
                │  持有
                ▼
          IModuleManager ──────────────────────────────────┐
                │  GetModules()                            │
                ▼                                          │
     FightModule（共 35 个系统）                            │
       Init · OnActive/OnDeactive · OnEnterFight/OnExitFight
       OnFightStart/OnFightEnd · Update · IsStepFinish · Stop
                │                                          │
                │ 驱动                                      │ 持有
                ▼                                          ▼
          FightActor                                   战场侧对象
       ├── FightMech    （机甲单位）             RangeItem · FightEnergyShield
       └── FightCrystal （建筑/塔/水晶）          Projectile · FightInterceptor
                │
                ├── BuffManager   ── 汇总激活中的增益（Buff）
                ├── DataSet       ── 按 IDataModifier 标记的实例叠加层
                └── FightSkill(s) ── 各自持有覆盖共享 ISkillData 的 DataSet
                            │
                            ▼
                     FightProperty
            AttackInterval · AttackRange · Damage · MoveSpeed
            ProjectileCount · ProjectileDuration · …
            带缓存，由 DataSet 变更监听失效重算
```

## 模块生命周期与系统清单

`FightModule` 由 `IModuleManager.GetModules()` 统一管理，其生命周期钩子包括：`Init(IModuleManager)`、`OnActive` / `OnDeactive`、`OnEnterFight` / `OnExitFight(isInterrupted)`、`OnFightStart` / `OnFightEnd`、`Update`、`IsStepFinish`、`Stop`。

原生 `GameRiver.Fight` 包含 35 个以 `System` 结尾的 `FightModule` 实现（其中 25 个覆写了生命周期钩子，其余 10 个由外部调用被动驱动）：

```text
AdvancedEnergyShieldSystem  AutoRecoverySystem      BuffSystem
BuildingSystem              BurrowSystem            ClearRangeItemSystem
CloakSystem                 CommanderSkillSystem    DeadEffectSystem
ExpSystem                   ExtraSkillSystem        FightConstructionSystem
FightCoreSystem             FightEffectSystem       FightGroupSystem
FightTeamSystem             InterceptSystem         IterationEffectSystem
LifeChangeEffectSystem      MechGrounpSystem        MineSystem
MoveAbilityRangeItemSystem  MoveAbilitySummonSystem ProjectileSystem
RangeItemSystem             ReactiveArmorSystem     RecoveryEffectSystem
SiegeModeEffectSystem       StealthTechSystem       SummonSystem
SuperDeploymentSystem       SupportUnitSystem       TeamTranslationSystem
TechnologySystem            WreckageRecoverySystem
```

## 单帧推进与结束判定

- `FightingState.Update` 驱动单个逻辑帧：依次调用各模块 `Update`，执行 `FightCoreSystem.TryDstroyTower`，再询问各模块 `IsStepFinish`。全部模块报告结束时战斗终止；否则调用 `FightCoreSystem.PreCalculate` 准备下一帧索敌，并调用 `RVOSimulatorFixed.DoFixedUpdate` 推进避障。
- `FightCoreSystem.Update` 调用 `GroupUpdate` 并逐阵营调用 `TeamUpdate`。`TeamUpdate` 在推进每台机甲前统计该阵营存活机甲数，再依次执行自身索敌、`SkillManager.Update` 与 `MotionController.Update`。同一机甲内技能决策早于移动决策；阵营内后更新的机甲直接观测同帧先更新机甲的状态变更。
- `FightCoreSystem.IsStepFinish` 在至多仅剩一个阵营仍有存活机甲时报告结束。下一帧起 `TeamUpdate` 进入战斗结束态，`SkillManager.Update` 不再推进技能状态机，仅令持有锁定的技能调用 `FightSkill.ExitFight`。机甲攻击能量塔不经过特殊指派，完全由普通索敌选中（见 [combat.md](combat.md)）。
- 战前修正（军官、科技、装备、能量塔技能）在原生部署期 `MAP_AddUnit` 调用 `TechnologySystem.AddTechnologyEffect` 写入叠加层；单位等级不写入 `DataSet`，而是在 `FightMech` 构造时绑定 `IMechLevelData`，由 `GetBaseLife` / `GetBaseDamage` 先乘以等级系数（见 [unit_levels.md](unit_levels.md)）。

## 原生对象模型

| 原生类型 | 含义 |
| --- | --- |
| `FightActor` | 具备生命、阵营、包围盒、增益与护盾的战斗实体基类 |
| `FightMech` | 机甲单位，持有技能、移动状态与编队归属 |
| `FightCrystal` | 建筑实体：能量塔（`IsTower`、`EnergyTower` / `ResearchCenter`）、中立水晶或可部署建筑（`Special`） |
| `FightTeam` / `FightTeamController` | 单个阵营及其资源与单位集合 |
| `IFightGroup` | 编队群组单元 |
| `FightSkill` | 拥有者名下的单个技能通道，覆盖共享 `ISkillData` |
| `RangeItem` | 地面地形区域，按类型归属各自 `RangeItemController` |
| `FightEnergyShield` | 独立护盾实体，由 `AdvancedEnergyShieldSystem` 管理 |
| `FightInterceptor` | 拦截源实体，由 `InterceptSystem` 管理 |
| `Projectile` | 飞行弹道实体，由 `ProjectileSystem` 管理 |

## 数据层与衍生属性通道

`DataSet` 按枚举索引（`MechDataChange{Float,FloatRate,Int}` 与 `SkillDataChange{Float,FloatRate,Int}`）维护三类带来源 `IDataModifier` 的容器：

- `List<DataInt>`（`DataIntGroup` 全 `Int32` 求和钳制，`DataIntSingleMax` / `DataIntSingleMin` 取单条极值）
- `List<AdditiveDataFloat>`（`ChangeDataFloat` 饱和累加并 `FPoint.Clamp`）
- `List<MultiplicativeDataFloat>`（`ChangeDataFloatRate` 区分正负：正值累加至 `GetDataFloatAddRate`，负值从 Q32.32 `1` 起连乘至 `GetDataFloatReduceRate`）

单通道组合公式以 `FightMech.CalculateMaxLife` 为代表：`(base + Σ value) × (1 + Σ enhance) × Π (1 − impair)`，转回 `Int32` 时向零截断一次（多条减益连乘见 [officer_effects.md](officer_effects.md)）。`BuffManager` 独立汇总活跃 `Buff`，不与 `DataSet` 混写。

`FightProperty`（`MechPropertyFloat` / `SkillPropertyFloat`）向依赖的叠加层索引注册变更监听，变脏后在 `Refresh()` 重算：

| 属性 | 读取来源 |
| --- | --- |
| `AttackIntervalProperty` | 技能 `GetDataFloatAddRate` / `GetDataFloatReduceRate`；`BuffManager` 攻击间隔增减率；下限钳制 `FPoint.Max` |
| `AttackRangeProperty` | 技能 `GetDataFloatAddRate` / `GetDataFloatReduceRate`；`BuffManager` 射程增减率（无下限钳制） |
| `DamageProperty` | `FightMech.GetBaseDamage`；技能 `GetDataFloatReduceRate`；`CalculateBaseDamage` 与 `CalculateDamage` |
| `MoveSpeedProperty` | `FightMech` 增减率与整数修正；`DataSet` 增减率；`BuffManager.GetMoveSpeedChangeValue` |
| `ProjectileCountProperty` | `DataSet.GetDataInt` |

## 伤害结算与攻击目标入口

- **伤害结算**：技能、弹道、战场技能、击杀爆炸、地雷、支援单位与建筑均实现 `IDamageProvider`，统一交由 `DamagePerformer`（`PrepareRangeTargets`、`PerformSingleEffect`、`PerformRangeEffect`）对 `FightActor` 执行扣血。
- **攻击目标**：`FightSkill.SearchAttackTarget` 接收锁定目标，优先返回拦截护盾，其次经 `WallConstructionTargetChecker` 返回路径上的城墙，否则返回锁定目标本身。`SkillAttackableChecker.Check` 与 `SkillAttackState.CheckAttackable` 在准备态与攻击态执行校验；存活锁定超出最大射程一律检查失败并 `StopAttack`，仅落入 `FightSkill.IsInAttackRange` 最小射程以内（`isMissingDistance`）才触发重搜。

## 锚点

- 单帧模块推进与终局判定：`FightingState.Update`、`FightController.AddModules`、`FightModule.Update`、`FightModule.IsStepFinish`、`FightCoreSystem.Update`、`FightCoreSystem.GroupUpdate`、`FightCoreSystem.TeamUpdate`、`FightCoreSystem.TryDstroyTower`、`FightCoreSystem.PreCalculate`、`FightCoreSystem.IsStepFinish`、`RVOSimulatorFixed.DoFixedUpdate`、`SkillManager.Update`、`FightSkill.ExitFight`
- 单位基线与三类叠加层容器：`FightMech.GetBaseLife`、`FightMech.GetBaseDamage`、`FightMech.CalculateMaxLife`、`DataSet.ChangeDataFloat`、`DataSet.ChangeDataFloatRate`、`DataSet.GetDataFloat`、`DataSet.GetDataFloatAddRate`、`DataSet.GetDataFloatReduceRate`、`DataSet.GetDataInt`、`AdditiveDataFloat.Refresh`、`MultiplicativeDataFloat.Refresh`、`DataIntGroup.Refresh`、`BuffManager.GetAmplifyDamageAddRate`、`BuffManager.GetAttackIntervalChangeAddRate`、`BuffManager.GetMoveSpeedChangeValue`
- 衍生属性缓存重算：`FightProperty.Refresh`、`AttackIntervalProperty.Refresh`、`AttackRangeProperty.Refresh`、`DamageProperty.CalculateDamage`、`MoveSpeedProperty.Refresh`、`ProjectileCountProperty.Refresh`
- 统一伤害与攻击目标检查：`DamagePerformer.PrepareRangeTargets`、`DamagePerformer.PerformSingleEffect`、`DamagePerformer.PerformRangeEffect`、`FightSkill.SearchAttackTarget`、`FightSkill.IsInAttackRange`、`SkillAttackableChecker.Check`、`SkillAttackState.CheckAttackable`、`SkillAttackState.Finish`、`SkillPrepareState.Update`

## 未确立

- `AttackIntervalProperty` 在技能与增益两通道同时修正攻击间隔时的原生精确跨通道组合算术尚未闭环。
- `FightController.AddModules` 的构造顺序是否严格等于全部 35 个模块的 `Update` 调用顺序尚未逐一核实。
- `MechDataChange*` 与 `SkillDataChange*` 未用索引的完整底层枚举编号尚未全部对照。
- 能量塔倒塌或末局收尾后战斗多跑一帧的排空机制具体归属哪一个模块的 `IsStepFinish` 尚未最终确认。
