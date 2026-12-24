# 战斗模拟器架构规范（Architecture）

## 范围

本契约定义 `crates/simulation` 战斗模拟器的整体软件架构：代码如何按准备层与战斗内核组织、单位衍生属性如何经三层叠加层求值、伤害结算与攻击目标检查如何收口到单一通道、编译与运行的显式拒绝（fail-closed）边界，以及模拟器必须遵守的确定性不变量。

本契约不规定具体游戏构建的原生类名、系统清单或单项机制的实证数值——目标构建的原生战斗架构与专项规则归 [`docs/rules/fight_architecture.md`](../../rules/fight_architecture.md) 与 [`docs/rules/`](../../rules/)；单位基线配置格式归 [unit-rules.md](unit-rules.md)。

三条核心架构原则贯穿整个模拟器：

- **显式分层与固定推进序**：战斗外编译装配与战斗内核推进严格隔离，各子系统在每帧按显式固定的顺序推进，不存在隐式哈希遍历序。
- **任何机制对单位数值的改动都经由带来源的叠加层或独立增益通道**：变更写入实例叠加层、技能叠加层或活跃增益集合，绝不直接覆写共享基线描述。
- **任何逻辑都不直接裸读基础数值**：衍生属性由共享描述与三层叠加合成求值，允许按依赖失效缓存，但缓存绝不影响输出。

## 代码组织

`crates/simulation/src/` 分为战斗外准备层与 `fight/` 战斗内核两大部分。

### 战斗外准备与数据层（`crates/simulation/src/`）

| 目录 / 文件 | 职责 |
| --- | --- |
| `compiled_catalog.rs`、`rules.rs` | 静态目录与只读单位/地图/能量塔配置描述 |
| `data.rs` | [数据层](#数据层)实现：单位/技能/增益三通道叠加层与 `Stats` 衍生属性求值 |
| `layout/` | 布局编译器：`mod.rs`（编队与全局校验）、`constructions.rs`（建筑区块）、`contraptions.rs`（护盾/导弹/拦截装置）、`commander_skills.rs`（战场技能与子效果） |
| `modifier/` | 战前 `Modifier` 装配层：`effects.rs`、`officers.rs`、`technologies.rs`、`equipment.rs`、`energy_tower.rs`、`buffs.rs`、`providers.rs`、`sources.rs`，将战前修正与被动源写入叠加层 |

### 战斗内核子系统（`crates/simulation/src/fight/`）

单台战斗单位在 `fight/mod.rs` 中表示为 `Actor`，组合 `Motion`（`motion.rs`）与 `SkillManager`（`skill/mod.rs`，含主技能及额外武器技能）；可开火建筑（`construction.rs`）持有同一套 `SkillManager`。无论拥有者是单位还是建筑，技能状态机均通过 `SkillRef` 与统一拥有者接口 `attacker.rs` 驱动，屏蔽位置、半径、射程、射角与武器转速差异；建筑不运行移动控制器，在技能更新后经同一套 `try_start_attack` 发起攻击。随机流直接复用 `mechcore_document::random`。

`crates/simulation/src/fight/` 按职责划分为六个子系统组：

| 子系统组 | 涵盖模块 | 职责 |
| --- | --- | --- |
| **主循环、部署与观测** | `mod.rs`、`run.rs`、`deploy.rs`、`preview.rs`、`observe.rs`、`identities.rs`、`statistics.rs`、`experience.rs`、`kills.rs`、`timers.rs`、`math.rs`、`grid.rs` | 单帧主循环推进、部署初始化与开战预搜索、零帧预览、流式观测、身份分配、统计与经验结算、定点数学 |
| **战斗实体与拥有者接口** | `mech.rs`、`mech_group.rs`、`construction.rs`、`attacker.rs`、`tower.rs`、`important_unit.rs`、`pilot.rs` | 单位快照与生命状态、编队链接组、建筑技能载体、统一攻击者接口、能量塔摧毁与强化、重要单位规则 |
| **索敌、移动与避障** | `search.rs`、`motion.rs`、`rvo.rs`、`path_finding.rs`、`building_collide.rs`、`underground.rs`、`fly.rs`、`super_deployment.rs` | 目标四叉树与索敌评分、移动状态机、采样 RVO 避障、大型单位绕塔寻路、建筑碰撞、潜地/升空切换与侧翼行军 |
| **技能状态机与攻击执行** | `skill/`（`mod.rs`、`check.rs`、`perform.rs`、`group.rs`、`extra.rs`、`side_arm.rs`、`around.rs`、`preemptive.rs`）、`projectile.rs`、`sweep.rs`、`line_range.rs`、`attack_count.rs`、`life_priority.rs` | 技能准备/攻击/冷却状态机、可攻击性与城墙/护盾目标校验、直击/弹道/激光/控制光束/扫射/先发/副武器/编组齐射执行与弹道飞行 |
| **伤害、防御与战场对象** | `damage.rs`、`building_damage.rs`、`additional_damage.rs`、`explosion.rs`、`kill_explosion.rs`、`chain.rs`、`diffusion.rs`、`shield.rs`、`spawn_shield.rs`、`reactive_armor.rs`、`intercept.rs`、`mine.rs`、`terrain.rs`、`clear_range_item.rs`、`dead_acid.rs`、`commander_skill.rs` | 统一伤害结算与范围溅射、连锁/扩散/自爆/击杀爆炸、战场与个人护盾、反应装甲、拦截装置、地雷、地面地形（火/油/酸）与战场技能 |
| **状态增益与专项机制** | `effects.rs`、`buff_cycle.rs`、`ignore_buff.rs`、`control.rs`、`burrow.rs`、`cloak.rs`、`stealth.rs`、`siege.rs`、`recovery.rs`、`repair.rs`、`rebirth.rs`、`wreckage.rs`、`support_unit.rs` | 增益周期与免疫、控制光束转阵营、掘地/隐身/潜行/攻城模式、自愈与维修、复活队列、残骸回收与战中生产线召唤 |

### 战前修正与显式拒绝边界

- **战前 `Modifier` 装配**：军官、科技、装备与能量塔技能在布局编译阶段通过 `modifier/` 统一写入单位与技能叠加层，再交由战斗内核消费；单位等级倍率独立乘算于基础血量与伤害之上，不占叠加层条目。
- **显式拒绝（fail-closed）**：编译阶段在遇到不支持的实体、效果参数或字段组合时不会静默跳过或半套用，而是继续收集双方全部拒绝项，以 `; ` 拼接为单条错误一次性汇报（阵营级拒绝只报告一次），明确指明触发拒绝的阵营、实体与原因。

## 数据层

数据层采用“共享只读描述 + 带来源叠加层 + 独立增益汇总”的三层结构，保证任何数值变化均可归因与无损撤销：

- **基线描述全局共享且只读**：同一单位或技能类型共享一份不可变基线配置，任何运行时逻辑不得改写。
- **叠加层按来源持有条目**：单位与技能各自维护三类修正容器——整数修正（求和或单条极值）、加法浮点修正（饱和累加与钳制）、比率修正（正向增强累加，负向减益独立连乘）。移除同一来源的修正只需删除对应条目并重算，无需反向扣减基值。
- **增益独立汇总**：活跃增益（Buff）在独立通道汇总，不与静态叠加层混写，保持相同数值的动态增益与静态修正可区分。

单通道组合公式为：

```text
(base + Σ value) × (1 + Σ enhance) × Π (1 − impair)
```

在转回整数时向零截断一次；多条减益以连乘组合而非负向累加。[MCFR](../mcfr/mcfr.md) 录制不保存叠加层明细，仅记录活跃增益及衍生属性求值结果。

## 伤害结算

战斗中所有伤害途径统一收口为“伤害描述（`DamageHit`）+ 单一结算执行器”：

- `DamageHit` 描述伤害来源、数值、瞄准目标、是否必中主目标、溅射中心与半径、作用空间域；
- `damage_targets` 是唯一决定范围受击名单的入口，按目标树顺序同时纳入符合条件的单位与存活可攻击建筑；
- `strike` 是唯一对单位或建筑扣血的入口；
- `perform_damage` 按序对受击名单扣血、记录 `damage` 事件，并将击杀产生的阵亡与摧毁列表返回给调用方按各自事件序记录（移出目标树推迟至本帧步进结束以维持遍历顺序）。

**新增伤害来源只需构造 `DamageHit`，不得另写扣血或溅射路径。**

## 攻击目标与技能状态机

技能决定实际开火目标的逻辑收口于单一路径：

- `search_attack_target` 接收锁定目标，优先返回拦截护盾，其次经 `wall_in_the_way` 返回路径上的城墙，否则返回锁定目标本身；
- `check_attackable` 与 `attack_state_check_attackable` 负责准备态与攻击态（连击间隙、出击等待期与出击结算前）的可攻击性校验；校验失败时经 `finish_attack` 或 `enter_idle_clearing_targets` 结束攻击并清空目标。

技能状态机遵守以下时序契约：

- 后摇不超过下一次攻击间隔（超出时截断至攻击间隔）；
- 刚进入新状态的那一帧不立即更新该状态；
- 已处于攻击态的技能在攻击间隔届满时直接发起下一击，不受移动状态回退阻断；
- 存活锁定超出最大射程一律终止攻击；仅当目标落入最小射程以内时才允许触发重搜并按规则更新攻击间隔；
- 战斗结束后的排空帧不再推进技能状态机，仅经 `exit_fight_when_over` 令持有锁定的技能退出战斗。

## 确定性不变量

本架构除继承底层定点与随机数不变量外，强制三条架构级不变量：

- **推进顺序固定且显式**：各子系统与实体遍历序为确定性序而非哈希表遍历序，同一种子重复运行必须以完全一致的顺序推进全部状态。
- **叠加层按来源集合重算，而非原地累乘逆推**：添加再移除同一修正必须精确还原原值。
- **衍生属性是共享描述与叠加层的纯函数**：任意时刻丢弃属性缓存重新求值都必须得出完全相同的结果，缓存机制绝不得影响数值输出。

## 保真边界

本契约规定战斗模拟器的分层架构、数据通道与共享骨架，不替代各专项机制的具体规则证明：

- 不承诺未单独声明的子系统间微时序；
- 不承诺未声明属性的具体跨通道组合公式；
- 凡超出已建模闭包的实体或效果组合，模拟器必须在编译或运行边界显式按名拒绝，绝不做近似。

## 待决问题

- **跨通道攻击间隔组合语义**：伤害与移速在多通道同时修正时均按“各通道数值与增强累加、减益连乘”统一合并；攻击间隔在技能与增益两通道同时修正时的组合契约尚未确立，`data.rs` 当前对此类组合显式拒绝。
