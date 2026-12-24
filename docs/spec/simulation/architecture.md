# 战斗架构规范（Architecture）

## 范围

本契约定义战斗模拟器的整体结构：什么是战斗机制、代码如何按子系统组织、单帧推进与终局如何驱动、伤害与攻击目标如何收口，以及单位的衍生战斗属性如何从共享描述与修正叠加层计算得出。它是各专项机制契约挂载的骨架，不规定单一机制的具体数值或细节——后者归 [rvo.md](rvo.md)、[quadtree.md](quadtree.md)、[unit-rules.md](unit-rules.md) 与 [`docs/rules/`](../../rules)。

该分层结构直接对应目标构建的原生战斗模型：模块体系、实体对象模型与衍生属性层三者协同，使得任一机制的变动都可以按层隔离核验。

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

三条核心原则贯穿整套架构：

- **一切运行逻辑都归属模块。** `FightCoreSystem` 只是 35 个系统之一，而非由特权主循环硬编码挂载所有机制。
- **任何机制对单位数值的改动都经由叠加层或增益通道。** 变更写入实例的 `DataSet`、技能的 `DataSet` 或 `BuffManager` 的活跃增益集合，绝不直接覆写共享基线描述。
- **任何逻辑都不直接裸读基础数值。** `FightProperty` 将共享描述与三层叠加合成后对外提供衍生属性，并在底层变更时失效重算。

## 代码组织

`crates/simulation/src/` 分为战斗外准备层与 `fight/` 战斗内核两大部分。

### 战斗外准备与数据层（`crates/simulation/src/`）

| 目录 / 文件 | 职责 |
| --- | --- |
| `compiled_catalog.rs`、`rules.rs` | 绑定当前 `GAME_VERSION` 的静态目录与只读单位/地图/能量塔配置描述 |
| `data.rs` | [数据层](#数据层)实现：单位/技能/增益三通道叠加层与 `Stats` 衍生属性求值 |
| `layout/` | 布局编译器：`mod.rs`（编队与全局校验）、`constructions.rs`（建筑区块）、`contraptions.rs`（护盾/导弹/拦截装置）、`commander_skills.rs`（战场技能与子效果） |
| `modifier/` | 战前 `Modifier` 装配层：`effects.rs`、`officers.rs`、`technologies.rs`、`equipment.rs`、`energy_tower.rs`、`buffs.rs`、`providers.rs`、`sources.rs`，将战前修正与被动源写入叠加层 |

早期的静态占位表 `module.rs` 已移除：布局编译与修正装配直接按字段与实体做完备校验，对闭包之外的机制或实体组合显式拒绝（fail-closed），不再经由空模块注册表做二次中转。

### 战斗内核子系统（`crates/simulation/src/fight/`）

单台机甲在 `fight/mod.rs` 中表示为 `Actor`，组合 `Motion`（`motion.rs`）与 `SkillManager`（`skill/mod.rs`，含主技能及额外武器技能）；可开火建筑（`construction.rs`）持有同一套 `SkillManager`。无论拥有者是机甲还是建筑，技能状态机均通过 `SkillRef` 与统一拥有者接口 `attacker.rs`（对应 `ISkillOwner` 与 `IAttacker`）驱动，屏蔽位置、半径、射程、射角与武器转速差异；建筑不运行移动控制器，在技能更新后经同一套 `try_start_attack` 发起攻击。随机流 `GrRandom` 直接复用 `mechcore_document::random`。

`crates/simulation/src/fight/` 按职责划分为六个子系统组：

| 子系统组 | 涵盖模块 | 职责 |
| --- | --- | --- |
| **主循环、部署与观测** | `mod.rs`、`run.rs`、`deploy.rs`、`preview.rs`、`observe.rs`、`identities.rs`、`statistics.rs`、`experience.rs`、`kills.rs`、`timers.rs`、`math.rs`、`grid.rs` | `FightCoreSystem` 帧推进、部署初始化与开战预搜索、零帧预览、流式观测、身份分配、统计与经验结算、定点数学 |
| **战斗实体与拥有者接口** | `mech.rs`、`mech_group.rs`、`construction.rs`、`attacker.rs`、`tower.rs`、`important_unit.rs`、`pilot.rs` | 机甲快照与生命状态、编队链接组、建筑技能载体、统一攻击者接口、能量塔摧毁与强化、重要单位规则 |
| **索敌、移动与避障** | `search.rs`、`motion.rs`、`rvo.rs`、`path_finding.rs`、`building_collide.rs`、`underground.rs`、`fly.rs`、`super_deployment.rs` | 目标四叉树与索敌评分、移动状态机、采样 RVO（[rvo.md](rvo.md)）、大型单位绕塔寻路、建筑碰撞、潜地/升空切换与侧翼行军 |
| **技能状态机与攻击执行** | `skill/`（`mod.rs`、`check.rs`、`perform.rs`、`group.rs`、`extra.rs`、`side_arm.rs`、`around.rs`、`preemptive.rs`）、`projectile.rs`、`sweep.rs`、`line_range.rs`、`attack_count.rs`、`life_priority.rs` | 技能准备/攻击/冷却状态机、可攻击性与城墙/护盾目标校验、直击/弹道/激光/控制光束/扫射/先发/副武器/编组齐射执行与弹道飞行 |
| **伤害、防御与战场对象** | `damage.rs`、`building_damage.rs`、`additional_damage.rs`、`explosion.rs`、`kill_explosion.rs`、`chain.rs`、`diffusion.rs`、`shield.rs`、`spawn_shield.rs`、`reactive_armor.rs`、`intercept.rs`、`mine.rs`、`terrain.rs`、`clear_range_item.rs`、`dead_acid.rs`、`commander_skill.rs` | 统一伤害结算与范围溅射、连锁/扩散/自爆/击杀爆炸、战场与个人护盾、反应装甲、拦截装置、地雷、地面地形（火/油/酸）与战场技能 |
| **状态增益与专项机制** | `effects.rs`、`buff_cycle.rs`、`ignore_buff.rs`、`control.rs`、`burrow.rs`、`cloak.rs`、`stealth.rs`、`siege.rs`、`recovery.rs`、`repair.rs`、`rebirth.rs`、`wreckage.rs`、`support_unit.rs` | 增益周期与免疫、控制光束转阵营、掘地/隐身/潜行/攻城模式、自愈与维修、复活队列、残骸回收与战中生产线召唤 |

## 模块划分

在原生战斗框架中，`FightModule` 是每个系统的基类，由 `IModuleManager.GetModules()` 统一管理。生命周期钩子构成模块与战斗框架之间的完整契约：

| 钩子 | 调用时机 |
| --- | --- |
| `Init(IModuleManager)` | 对局装配模块时 |
| `OnActive` / `OnDeactive` | 模块启用或停用时 |
| `OnEnterFight` / `OnExitFight(isInterrupted)` | 进入与退出战斗场景时 |
| `OnFightStart` / `OnFightEnd` | 战斗正式开始与结束时 |
| `Update` | 单次逻辑帧推进 |
| `IsStepFinish` | 询问本模块是否已满足当前推进终结条件 |
| `Stop` | 对局销毁清理时 |

原生 `GameRiver.Fight` 共包含 35 个以 `System` 结尾的 `FightModule` 实现（其中 25 个覆写了生命周期钩子，其余 10 个由外部调用被动驱动）：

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

### 战前修正、等级与严格拒绝边界

- **战前 `Modifier` 装配**：军官、科技、装备与能量塔技能在开战前写入单位（对应原生部署期 `MAP_AddUnit` 调用 `TechnologySystem.AddTechnologyEffect`），因此模拟器在构图阶段的 `modifier/` 中统一完成写入，再将结果交由战斗内核消费。
- **单位等级倍率**：等级不是 `DataSet` 修正项。`FightMech` 在构造时绑定 `IMechLevelData`，`GetBaseLife` 与 `GetBaseDamage` 先将基础描述乘以等级系数，所有叠加层再作用于该乘积之上（见 [unit_levels.md](../../rules/unit_levels.md)）。
- **显式拒绝（fail-closed）**：编译阶段在遇到不支持的实体、效果参数或字段组合时不会静默跳过或半套用，而是继续收集双方全部拒绝项，以 `; ` 拼接为单条错误一次性汇报（作用于多支编队的阵营级拒绝如军官只报告一次），明确指明触发拒绝的阵营、实体与原因。

### 单帧推进与战斗结束

`FightingState.Update` 驱动单个逻辑帧的推进：依次调用各模块的 `Update`，再执行 `FightCoreSystem.TryDstroyTower`，随后询问各模块的 `IsStepFinish`。当全部模块均报告结束时战斗终止；否则调用 `FightCoreSystem.PreCalculate` 准备下一帧索敌数据，并调用 `RVOSimulatorFixed.DoFixedUpdate` 推进避障计数与求解。

`FightCoreSystem.Update` 调用 `GroupUpdate` 并逐阵营调用 `TeamUpdate`。`TeamUpdate` 在推进每台机甲前统计该阵营当前存活机甲数，再依次执行该机甲的自身索敌、`SkillManager.Update` 与 `MotionController.Update`。因此在同一台机甲内部，技能决策早于移动决策；而在阵营内部，后更新的机甲会直接观测到同帧先更新机甲所产生的状态变化。

`FightCoreSystem.IsStepFinish` 决定胜负收尾：一旦至多只剩一个阵营仍有存活机甲，便报告结束；从下一帧起，`TeamUpdate` 在“战斗已结束”状态下遍历机甲，此时 `SkillManager.Update` 不再推进任何技能状态机，仅让持有锁定的技能退出战斗（`FightSkill.ExitFight`），模拟器对应为 `exit_fight_when_over`。机甲攻击能量塔不经过特殊指派，完全由普通索敌规则选中（见 [combat.md](../../rules/combat.md)）。

## 对象模型

| 原生类型 | 含义 |
| --- | --- |
| `FightActor` | 具备生命、阵营、包围盒、增益与护盾的战斗实体基类 |
| `FightMech` | 机甲单位，持有技能、移动状态与编队归属 |
| `FightCrystal` | 建筑实体：能量塔（`IsTower`、`EnergyTower` / `ResearchCenter`）、中立水晶或可部署建筑（`Special`） |
| `FightTeam` / `FightTeamController` | 单个阵营及其所属资源与单位集合 |
| `IFightGroup` | 编队，群组行为的组织单元 |
| `FightSkill` | 拥有者名下的单个技能通道，覆盖共享 `ISkillData` |
| `RangeItem` | 地面地形区域，按类型归属各自 `RangeItemController` |
| `FightEnergyShield` | 独立护盾实体，由 `AdvancedEnergyShieldSystem` 管理 |
| `FightInterceptor` | 拦截源实体，由 `InterceptSystem` 管理 |
| `Projectile` | 飞行中的弹道实体，由 `ProjectileSystem` 管理 |

[MCFR](../mcfr/mcfr.md) 将存活机甲、待复活任务、建筑、护盾、地形、弹道、编队与统计分别记录在独立集合中，技能状态仍嵌套在对应拥有者之下。

## 数据层

数据层保留“共享描述 + 带来源叠加层 + 独立增益汇总”的三层结构，确保任何数值变化均可事后归因与无损撤销：

- **基线描述全局共享且只读**：同一单位类型共享一份单位描述，同一技能类型共享一份 `ISkillData`，任何运行时逻辑不得改写它们。
- **修正是有归属者的叠加条目**：`DataSet` 按索引持有三类条目，每次写入都绑定来源 `IDataModifier`（如 `ChangeDataFloat(index, IDataModifier, value)`），使得科技、装备或增益在添加与移除时无需反向扣减基值：

| 类型 | 读取接口 | 语义 |
| --- | --- | --- |
| `Float` | `GetDataFloat(index)` | 加法数值修正 |
| `FloatRate` | `GetDataFloatAddRate(index)` / `GetDataFloatReduceRate(index)` | 增益累加率与减益连乘率 |
| `Int` | `GetDataInt(index)` | 整数修正 |

索引由 `MechDataChange{Float,FloatRate,Int}` 与 `SkillDataChange{Float,FloatRate,Int}` 枚举定义；技能自身修正经由 `FightSkill.AddData(SkillDataChangeFloat, IDataModifier, value)` 写入。

- **增益独立汇总**：`BuffManager` 汇总实体当前激活的 `Buff`，通过 `GetAmplifyDamageAddRate`、`GetAttackIntervalChangeAddRate` 等接口暴露总值，不与 `DataSet` 混写，保证数值相同的增益与静态修正仍可区分。

因此单位的完整数值态等价于**一份共享描述加上三个叠加通道**（单位 `DataSet`、技能 `DataSet`、增益 `BuffManager`）。MCFR 录制不保存叠加层明细，仅记录活跃增益以及经属性层计算出的最终结果数值。

## 衍生属性

`FightProperty` 是带失效缓存的衍生数值。它向所依赖的叠加层索引注册变更监听（`RegisterDataChangedEventFloat` / `FloatRate` / `Int`），在任一依赖变动时置脏并于 `Refresh()` 中重算；`MechPropertyFloat` 挂载在 `FightMech` 上，`SkillPropertyFloat` 挂载在 `FightSkill` 上。

各核心属性的依赖输入如下：

| 属性 | 读取来源 |
| --- | --- |
| `AttackIntervalProperty` | 技能 `GetDataFloatAddRate` / `GetDataFloatReduceRate`；`BuffManager` 攻击间隔与额外攻击间隔增减率；下限钳制 `FPoint.Max` |
| `AttackRangeProperty` | 技能 `GetDataFloatAddRate` / `GetDataFloatReduceRate`；`BuffManager` 射程与额外射程增减率 |
| `DamageProperty` | `FightMech.GetBaseDamage`；技能 `GetDataFloatReduceRate`；自身 `CalculateBaseDamage` 与 `CalculateDamage` |
| `MoveSpeedProperty` | `FightMech` `GetDataFloatAddRate` / `GetDataFloatReduceRate` / `GetDataInt`；`DataSet` 增减率；`BuffManager.GetMoveSpeedChangeValue` |
| `ProjectileCountProperty` | `DataSet.GetDataInt` |

### 修正组合规则

`DataSet` 内部维护三类容器：

```text
List<DataInt>                 intDatas        整数修正
List<AdditiveDataFloat>       floatDatas      ChangeDataFloat      —— 数值加减
List<MultiplicativeDataFloat> floatRateDatas  ChangeDataFloatRate  —— 比率修正
```

- **`DataInt`**：抽象基类，由子类决定聚合方式——`DataIntGroup` 对全部条目求和并钳制在构造给定的上下界内，`DataIntSingleMax` 取最大单条，`DataIntSingleMin` 取最小单条。`FightMech` 使用 `DataIntGroup(0x80000000, 0x7FFFFFFF, 0)`，等价于全 `Int32` 范围内的直接求和。
- **`AdditiveDataFloat`**：在饱和保护下累加所有条目，并按 `Min`/`Max` 调用 `FPoint.Clamp` 钳制。
- **`MultiplicativeDataFloat`**：维护**两个**独立累加器——正向增强累加器初始为 `0`，负向减益连乘器初始为 `1`（Q32.32 `0x100000000`）。遍历条目时按 `FPoint.op_GreaterThan` 区分正负，正值累加至 `GetDataFloatAddRate`，负值连乘入 `GetDataFloatReduceRate`。

单通道组合公式为（以 `FightMech.CalculateMaxLife` 为代表）：

```text
(base + Σ value) × (1 + Σ enhance) × Π (1 − impair)
```

在转回 `Int32` 时向零截断一次。**减益不是负向增益**：两条 `0.11` 减益组合为 `0.89 × 0.89`，而非 `1 − 0.22`（详见 [officer_effects.md](../../rules/officer_effects.md)）。攻击间隔存在下限钳制，射程无下限钳制。

## 伤害结算

战斗中所有造成伤害的途径都统一收口为“伤害描述提供者 + 单一结算执行器”：原生 `IDamageProvider`（由技能、弹道、战场技能、击杀爆炸、地雷、支援单位与建筑共同实现）提供伤害值、溅射半径、主目标、最大目标数与作用目标类型；`DamagePerformer` 统一执行结算——`PrepareRangeTargets` 决定受击名单，`PerformSingleEffect` / `PerformRangeEffect` 执行扣血。受击对象统一为 `FightActor`，因此机甲与建筑走同一条扣血路径。

模拟器保持相同拆分：

| 原生 | 模拟器 |
| --- | --- |
| `IDamageProvider` | `DamageHit`：来源、伤害值、瞄准目标、是否无视位置必中主目标、溅射中心与半径、作用空间域 |
| `DamagePerformer.PrepareRangeTargets` | `damage_targets`：唯一决定命中目标名单的入口 |
| 单个目标扣血 | `strike`：唯一对机甲或建筑扣血的入口 |
| `PerformRangeEffect` | `perform_damage`：按序对每个目标扣血并为实际失血者记录 `damage` 事件 |

**新增伤害来源只需构造 `DamageHit`，不得另写结算路径。** 直击、弹道落点与激光均构造自身 `DamageHit` 交由执行器结算（无溅射的激光跳过范围检索）。各类来源仅在后续事件记录顺序上存在差异（例如弹道先记录自身销毁事件，再记录它引发的阵亡事件），因此阵亡机甲与摧毁建筑列表由执行器返回给调用方统一记录。

**范围溅射同时覆盖机甲与建筑，并保持目标树顺序。** `damage_targets` 遍历敌方目标树（城墙与机甲共存于同一树中），按射程与空间域纳入所有符合条件的机甲，以及所有边缘进入溅射半径的存活可攻击建筑，每个命中目标承受全额伤害。击杀引发的阵亡与摧毁按受击顺序返回，并在本帧步进结束后移出目标树以维持其余成员的遍历顺序。

## 攻击目标

技能决定武器实际开火目标的逻辑收口于单一路径，所有建筑与护盾拦截规则都由此接入武器：原生 `FightSkill.SearchAttackTarget` 接收锁定目标，优先返回拦截护盾，其次返回路径上的城墙（`WallConstructionTargetChecker` 的唯一调用点），否则返回锁定目标本身。空闲态在持有锁定时每帧调用它；准备态每帧以及攻击态在连击间隙与抬手前摇期间通过 `SkillAttackableChecker.Check` 调用它。`SkillAttackState.CheckAttackable` 会先剔除已摧毁的建筑攻击目标再询问检查器；检查失败则结束攻击（`StopAttack` 清空锁定，技能进入冷却并清空目标回到空闲态）。

| 原生 | 模拟器 |
| --- | --- |
| `FightSkill.SearchAttackTarget` | `search_attack_target`（`wall_in_the_way` 的唯一调用点） |
| `SkillAttackableChecker.Check` | `check_attackable` |
| `SkillAttackState.CheckAttackable` | `attack_state_check_attackable`（在 `between_blows` 成立时调用） |
| `SkillAttackState.Finish` | `finish_attack`（转入冷却保持或直接回到空闲态） |
| `SkillPrepareState` 检查失败 | `enter_idle_clearing_targets` |

该状态机同时满足以下时序契约：

- 可攻击性检查在连击间隙、出击等待期以及出击当帧结算前运行；
- 后摇不超过下一次攻击间隔（若配置后摇更长，则截断至攻击间隔）；
- 对所有单位，攻击态均长于后摇；
- 刚进入新状态的那一帧不立即更新该状态：机甲进入射程当帧即转入准备态或攻击态（即使朝向仍在修正中），首次出击等待准备态结束后的下一帧；
- 已处于攻击态的技能在攻击间隔届满时直接发起下一击，不受移动状态回退阻断（仅从空闲态重新进入攻击态时需等待一帧）；无独立机甲主体的单位在回到攻击态但射角未对准时仅等待射角满足，不被移动状态额外锁死。

**编组索敌边界。** 编组技能按槽位顺序执行索敌与可攻击检查，每个槽位确定目标后将其锁定同步发布至机甲。普通索敌排除同组兄弟槽位已持有的锁定，并依据技能配置决定是否允许共享目标；子槽位射程规则见 [combat.md](../../rules/combat.md#a-grouped-slot-searches-around-its-siblings-locks)。当前拒绝“将共享锁定动态重分配至未锁定新目标”与“子槽位离开自身攻击区”两类未覆盖路径。编组齐射仅支持打击类武器（见 [combat.md](../../rules/combat.md#a-fusillade-fires-with-its-core)）；既有准备偏移与逐槽城墙检查独立于本索敌契约。

**存活锁定超出最大射程时终止攻击。** 攻击区域检查失败后，`Check` 仅在 `IsAttackTargetInAttackArea` 报告 `isMissingDistance`（即目标落入 `FightSkill.IsInAttackRange` 的最小射程 `min_range` 以内，而非超出最大射程 `range`）时才重新索敌。因此，存活锁定走出最大射程会导致所有技能（无论是否启用快速切换）检查失败并结束攻击；仅当目标进入最小射程内时，检查器才向 `SearchLockTarget` 传入 `CheckWhenLoseTarget`，若找到位于攻击区的新目标则通过检查；若此时正处于一击进行中，还会调用 `ResetAttackData` 重抽攻击间隔，并在本攻击态尚未完成任何一击且当前非有效目标抬手前摇时归还等待时间。快速切换标志（`quick_switch_target`）仅在 `Check` 的重搜分支中读取。

## 确定性不变量

本架构除继承底层定点与随机数不变量外，额外强制三条架构级不变量：

- **模块推进顺序固定且显式**：各系统驱动顺序为编译期常量而非哈希表遍历序，同一种子重复运行必须以完全一致的顺序驱动全部系统。
- **叠加层是带来源标记的条目集合，而非原地累乘累计值**：添加再移除同一修正必须精确还原原值，因为衍生属性始终由当前条目集合重算而非逆运算回退。
- **衍生属性是共享描述与叠加层的纯函数**：属性允许缓存并在依赖变更时失效，但任意时刻丢弃缓存重新求值都必须得出完全相同的结果，缓存机制绝不得影响数值输出。

## 保真边界

本契约规定的是战斗模拟器的分层架构与共享骨架，不替代各具体机制的规则证明。以下三点明确不在本文档担保范围内：

- **不承诺未单独声明的模块间微时序**：某系统拥有 `Update` 钩子仅表明其每帧运行，并不单独规定它在同帧内相对其他系统的精确先后（专项时序归各自规则文档）。
- **不承诺未声明属性的具体跨通道公式**：属性表仅列出依赖输入集合，具体合成算术归各属性与对应规则文档定义。
- **未覆盖机制一律显式拒绝，绝不做近似**：凡超出已建模闭包的实体或效果组合，模拟器必须在编译或运行边界按名拒绝。

## 待决问题

- **`AttackIntervalProperty` 的跨通道组合算术**：伤害与移速在多通道同时修正时均按“各通道数值与增强累加、减益连乘”统一合并；攻击间隔在同时存在两个通道（如技能与增益）修正时的原生精确组合算术尚未闭环，因此 `data.rs` 目前对跨通道同时修正攻击间隔显式拒绝。
- **模块之间的确切 `Update` 顺序**：`FightController.AddModules` 中 `FightCoreSystem` 先于 `ProjectileSystem` 构造，这与“弹道命中在全部机甲更新之后结算”的需求一致，但构造顺序是否严格等于所有 35 个模块的 `Update` 调用顺序尚未逐一核实。
- **`MechDataChange*` 与 `SkillDataChange*` 的完整底层枚举索引映射**：枚举名与录制字段名已对应，但所有未用索引的底层数值编号尚未全部对照。
- **其余模块的 `IsStepFinish` 判定条件**：`FightCoreSystem` 的结束判定已明确，能量塔倒塌或末局收尾后战斗多跑一帧的排空机制归属哪个模块的 `IsStepFinish` 尚未最终确认，目前由内核作为独立排空步骤维持等价行为。
