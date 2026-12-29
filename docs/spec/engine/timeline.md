# Mechcore 时间轴格式规范（Timeline）

## 范围

本契约定义 `mechcore-engine`（`crates/engine/src/timeline`）输出的回放时间轴文档 **`Timeline`**（`schema: "mechcore.timeline"`，`schema_version: 2`）的权威 JSON 结构、单位量化规则、流式帧投影语义与规范形式，涵盖：

- 录制级元数据、场地边界、部署区与开战首帧 `S(0)` 语义状态（`field`、`regions`、`opening`）；
- 双边核心、单位清单、战场技能槽与幸存者归因（`cores`、`rosters`、`arsenals`、`score_sources`）；
- 以对象为中心转置后的逐帧轨道与稀疏区间：`units`（含多段存活生命、阵营切换、技能槽位语义元数据、攻击动作周期、技能状态机、独立武器转角、增益、策反进度、产兵时钟与预留自定义状态机区间）、`rebirths`、`buildings`、`projectiles`、`shields`、`terrains`；
- 战场技能部署元数据与触发帧（`deployments`）；
- 实时编队经验轨道（`formations`）与实时战损/击杀统计轨道（`statistics`）；
- 与 MCFR 15 种离散迁移事件无损对齐的统一事件流（`events`）。

与兄弟契约的分工：

- [`mcfr.md`](../mcfr/mcfr.md)：定义权威录制的逐帧表、身份清单（`identities.json`）、事件表与结算（`Settlement`）；`Timeline` 的所有战斗实体、身份归属、状态机与事件严格投影自 MCFR，绝不另建启发式归属或独立事件语义；
- [`stream.md`](../mcfr/stream.md)：定义 `TimelineBuilder` 作为标准 `FrameSink` 消费实时帧流或归档回放的流式生命周期（`on_start` → 可选 `on_identity_delta` → 逐帧 `on_tick` → `on_finish`），支持模拟器零全量内存录制直出时间轴；
- [`pack.md`](../modpack/pack.md)：定义运行时 `ModPack` 规则包及其前端视觉与本地化资产清单（`assets/manifest.json`、`assets/i18n/<locale>.json`）；
- [`engine.md`](engine.md)：定义生成 `Timeline` 的 Rust 门面入口（`prepare_session`、`compute_round`、`timeline_from_recording`、`timeline_from_layout`、`timeline_from_state` 与 `TimelineView`）与错误分类；
- [`layout.md`](../document/layout.md)、[`match.md`](../document/match.md)、[`state.md`](../document/state.md)：定义战前布局、对局开局态与部署动作（`opening`、`rosters`、`arsenals`、`cores` 的经济与历史价格来源）。

### 引擎层与渲染宿主层的职责分层

本规范在 `mechcore`（规则与逻辑层）与上层渲染宿主之间划定明确边界：

- **`mechcore`（本规范覆盖）**：输出与 MCFR 同源的纯逻辑事实与统一 **ModPack 语义键**——实体权威 ID、语义键（`kind` / `skill_key` / `tech_key` / `key`）、逻辑坐标/速度/朝向、由技能状态机直接提取的攻击周期（`AttackCycle`）与非攻击态区间（`SkillStateSpan`）、独立武器逻辑旋转角（`WeaponRotationTrack`）、实时经验与战损统计、15 种完整事件，以及开战首帧 `S(0)` 的纯语义部署净变更（`opening`）。**`Timeline` 不携带任何展示名称、效果说明文案、图标键或视觉样式参数**；
- **渲染宿主层（消费 [`pack.md#视觉与本地化资产清单assets`](../modpack/pack.md#视觉与本地化资产清单assets)）**：以 `(unit_key, skill_key, active_tech_keys)` 等语义键为唯一查表键，从合并后的 `ModPack` 资产清单与本地化文件解析 3D 模型、枪口/喷口挂点、骨骼动画、VFX 预设/覆盖与多语言文本，并自主决定 `S(0)` 首帧标注的视觉样式。任何模型资产、本地化文案或表现覆盖变更均只发生在资产清单与渲染宿主层，不改动本契约。

---

## 公共编码与量化约定

### 坐标系与数值量化

所有空间与角度值均从 MCFR 的 Q32.32 定点数按最近整数四舍五入量化为有符号 64 位整数（`scaled(raw, scale) = (raw * scale + 2^31) >> 32`）：

| 物理量 | 单位 | 换算关系 | 说明 |
| --- | --- | --- | --- |
| 坐标、长度、半径、尺寸 | 厘米（`cm`） | `raw_q32 * 100` | 左手 Y 轴朝上世界坐标系：`+x` 向右、`+z` 向北、`+y` 向上 |
| 速度 | 厘米/秒（`cm/s`） | `raw_q32 * 100` | 对应 MCFR `velocity`、`move_speed` |
| 朝向与旋转角 | 0.1 度（`0..3600`） | `(raw_q32 * 10).rem_euclid(3600)` | `0` 指向 `+z`，顺时针 `900` 指向 `+x` |
| 经验（实时轨道） | 0.01 经验（`centi-exp`） | `max(0, raw_q32) * 100` | MCFR 负值哨兵 `-1.0` 规范化为 `0` |
| 时间（部署配置） | 毫秒（`ms`） | `raw_q32 * 1000` | 用于 `Deployment` 的延迟/间隔与 `siege_elapsed` |
| 逻辑帧 | `u32` | `0..=ticks` | `0` 为入战初始帧 `S(0)`，`1..=ticks` 为战斗推进帧；帧率由 `ticks_per_second` 给出（固定 `20`） |

### 区间端点约定

- **采样闭区间 `[from, to]`**：所有直接对应 MCFR 逐帧状态表的对象与区间（`UnitSpan`、`TeamSpan`、`TargetSpan`、`SkillTargetSpan`、`SkillStateSpan`、`BuffSpan`、`ControlSpan`、`ProductionLineTrack`、`CustomStateSpan`、`RebirthSpan`、`FollowTargetSpan`、`Building`、`Projectile`、`Shield`、`TerrainFrame`、`FormationTrack`、`StatisticTrack`）一律采用**双端闭区间** `from <= to`，覆盖逻辑帧 `from..=to`，轨道长度为 `to - from + 1`。
- **攻击周期 `[start_tick, end_tick]`**：`AttackCycle` 采用双端闭区间 `start_tick <= end_tick`（瞬发单帧攻击满足 `start_tick == impact_tick == end_tick`）。
- **钻地、过渡运动与升空过渡区间 `[from, to)`**：`UndergroundTransition`、`LocomotionTransition` 与 `FlyTransition` 采用左闭右开区间 `from < to`，观测帧数为 `to - from`，完整过渡时长由 `duration`（逻辑帧数）给出。

### 统一实体引用（`ObjectRef`）

全文档统一复用 MCFR 的结构体引用编码，不再使用私有前缀字符串或正负整数映射：

```json
{ "kind": "unit", "id": 12 }
```

`kind` 取值与 MCFR `ObjectKind` 完全一致：`"unit"`、`"projectile"`、`"building"`、`"shield"`、`"terrain"`、`"battle_skill"`；`id` 为对应命名空间从 `1` 起的正整数。

### 差分游程轨道（`Track`）

高频逐帧整数序列编码为 JSON 混合数组 `Track`：

- 整数元素 `d` 表示相对上一帧的差分值（首元素为绝对初值）；
- 字符串元素 `"k"`（`k >= 3`）表示连续保持当前值不变 `k` 帧；
- 消费端从 `acc = 0` 顺序累加整数、遇到字符串 `"k"` 时重复输出 `acc` 共 `k` 次，即可无损还原完整长度的 `i64` 序列。

### 流式投影契约（`FrameSink`）

`TimelineBuilder` 实现 [`stream.md`](../mcfr/stream.md) 的 `FrameSink` 接口：

- `on_start` 记录规则包兼容构建号、生产者与布局上下文；
- `on_tick` 仅依赖帧内 `ObjectRef(kind, id)` 增量追加轨道、稀疏区间与事件，不要求提前持有完整 `Identities` 或 `Settlement`；
- 若上游支持实时沙盘或边算边播，可通过 `on_identity_delta` 提前解析新增实体语义键；
- `on_finish(identities, settlement)` 一次性补齐所有实体身份归属（建筑类别/语义键、编队与结算经验、部署技能实例关联、终帧得分归因）并冻结输出 `Timeline`。

---

## 顶层结构（`Timeline`）

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `schema` | `string` | 是 | 固定 `"mechcore.timeline"` |
| `schema_version` | `u32` | 是 | 时间轴格式版本，当前固定为 `2`（全量语义键与零文案版本） |
| `game_build` | `string` | 是 | 录制对应的规则包兼容构建标识（对齐当前加载 `ModPack` 的 `compat_build`） |
| `producer` | `"game" \| "simulator"` | 是 | 录制生产者 |
| `round` | `i32` | 是 | 战斗回合号 |
| `ticks` | `u32` | 是 | 终止逻辑帧号（`>= 1`，状态轨道覆盖 `S(0)..S(ticks)`，事件覆盖 `E(1)..E(ticks)`） |
| `ticks_per_second` | `u32` | 是 | 每秒逻辑帧数（固定 `20`） |
| `cores` | `[Core, Core]` | 是 | 蓝方（下标 `0`）与红方（下标 `1`）核心血量、补给、军官键与能量塔卡面 |
| `rosters` | `[RosterEntry[], RosterEntry[]]` | 是 | 双方部署单位清单与科技激活/价格信息 |
| `arsenals` | `[Arsenal, Arsenal]` | 是 | 双方战场技能槽与未装备物品栏 |
| `score_sources` | `ScoreSource[]` | 是 | 终帧幸存单位对核心扣血的逐体归因（空数组表示无归因或归因降级） |
| `field` | `{ half_width: i64, half_depth: i64 }` | 是 | 包覆六个部署区、开局部署态（含移动前原位与被回收对象）与全场实体外加 25 米边距的画布半宽与半深（`cm`） |
| `regions` | `DeploymentRegion[]` | 是 | 双方主区与两侧翼共 6 个部署矩形区域，每项为 `{ team: u32, flank: bool, x0: i64, z0: i64, x1: i64, z1: i64 }`（世界坐标 `cm`） |
| `opening` | `Opening` | 是 | 开战首帧（逻辑第 `0` 帧 `S(0)`）的部署态快照与本回合净生效操作语义 |
| `units` | `Unit[]` | 是 | 全部战斗单位（含开局部署、召唤、衍生及同帧生灭单位） |
| `rebirths` | `Rebirth[]` | 是 | 处于复活等待任务中的单位轨迹（来自 `rebirths.parquet`；无复活时为空数组） |
| `buildings` | `Building[]` | 是 | 双方双塔、防御建筑与拦截器装置 |
| `projectiles` | `Projectile[]` | 是 | 曾进入 `projectiles.parquet` 的全部飞行投射物 |
| `shields` | `Shield[]` | 是 | 全部战场球形护盾（来自 `shields.parquet` 与 `identities.shields`） |
| `terrains` | `Terrain[]` | 是 | 全部动态战场地形（来自 `terrains.parquet` 与 `identities.terrains`） |
| `deployments` | `Deployment[]` | 是 | 本回合释放的指挥官战斗类战场技能部署几何与实例/触发帧关联 |
| `formations` | `FormationTrack[]` | 是 | 全部开局部署编队的逐帧经验与战后结算经验（来自 `formations.parquet`、`identities.formations` 与 `meta.json.settlement`） |
| `statistics` | `StatisticTrack[]` | 是 | 逐帧累计战损、实伤、击杀与承伤统计（来自 `statistics.parquet`） |
| `events` | `TimelineEvent[]` | 是 | 与 MCFR `events.parquet` 1:1 对应的完整 15 类离散迁移事件流 |

---

## 核心、清单、技能栏与开战首帧（`opening`）

### `Core`、`Officer`、`TowerCards`、`ScoreSource`

- `Core = { seat: "blue" | "red", begin: i32 | null, damage: i32, supply: i32, officers: Officer[], tower_cards: TowerCards }`：
  - `damage` 取自 `settlement.teams[1 - team].score`；独立 `layout` / `fight` 会话按约定将双边 `begin = 1` 以便展示结算伤害，直接调用 `timeline_from_recording` 且未附带对局核心历史时 `begin` 为 `null`；整场对局的核心血量上限属于跨回合展示元数据，由持有整场 `match` 的上层宿主自行从开局状态推导，不纳入单回合 `Timeline`；
  - `officers[]` 为 `{ key: string }`（`ModPack` 军官语义键，不含展示名称或效果文案，由消费端查 `assets/i18n` 与 `assets/manifest.json`）；
  - `TowerCards = { energy: TowerChoice[], blueprints: TowerChoice[] }`，其中 `TowerChoice = { key: string, active: bool, activated_this_round?: bool, supply: i32 }`（`key` 为能量塔技能或蓝图语义键，`activated_this_round` 仅在本回合新激活时写出 `true`，单回合输入省略）。
- `ScoreSource = { unit: u64, team: u32, score: i64, x: i64, y: i64, z: i64 }`：按终帧存活单位归因的得分与终帧位置（`cm`），双边合计校验等于 `settlement.teams[team].score`。
- `RosterEntry = { kind: string, count: usize, count_before?: usize, investment_supply: i64, techs: RosterTechnology[] }`：其中 `RosterTechnology = { key: string, active: bool, activated_this_round: bool, emp_immune?: bool, purchase_supply?: i32 }`（`key` 为科技语义键，`emp_immune` 仅在科技免疫电磁禁用时写出 `true`，`purchase_supply` 为已激活时的实际历史花销或未激活时的当前报价，缺少对局历史时省略），渲染宿主可直接据此在编队框与单位姿态上区分回合前已激活科技、本回合新激活科技以及不受电磁禁用影响的科技。
- `Arsenal = { skills: SkillSlot[], equipment: HeldItem[] }`：部署结束后的技能栏与未穿戴装备库存，其中 `SkillSlot = { key: string, cooldown: i32, used: bool, released: bool }`（`key` 为战场技能语义键），`HeldItem = { key: string }`（`key` 为装备语义键）。

### `Opening`（逻辑首帧 `S(0)` 的部署净操作语义）

战斗状态轨道（`units`、`buildings`、`shields`、`terrains`、`formations`、`statistics` 等）严格与 MCFR 对齐自 `S(0)`（第 `0` 帧）开始，完整承载开战零点全部实体位置、朝向、属性与状态（`events` 与 `projectiles`/`rebirths` 自第 `1` 帧开始）；`opening` 在此基础上提供逻辑第 `0` 帧的部署来源与本回合净生效操作语义（购买/移动/升级/回收/增援日志），供渲染宿主在 `t = 0` 与 `0 -> 1` 过渡期间自由解析呈现：

```text
Opening = {
  sides                   : [OpeningSide, OpeningSide],
  formations              : OpeningFormation[],
  recovered_constructions : RecoveredConstruction[],  // 空时省略
  new_contraptions        : NewContraption[]          // 空时省略
}
```

- **`OpeningSide`（单边开局经济与塔/商店变更）**：
  - `opening_supply?: i32`：部署开始前的可用补给（仅 `match` 回合存在）；
  - `reinforce_choice?: { kind: "card", key: string } | { kind: "refund", amount: i32 }`：本回合增援选牌（以卡牌语义键 `key` 标识）或拿补给决策；
  - `unlocked_units?: string[]`：本回合新解锁的单位语义键列表；
  - `tower_strengthen_levels?: i32[]`：开战时双塔强化等级 `[energy_tower, research_center]`（全 `0` 省略）；
  - `tower_strengthened?: i32[]`：本回合双塔净提升等级（全 `0` 省略）；
  - `actions?: OpeningAction[]`：本回合该侧按决策顺序记录的部署操作条目（仅 `match` 回合存在；空时省略）。每条为 `{ type, key?, unit?, tech?, placement_index?, level?, flank?, supply, spent }`，其中 `spent` 为本次动作消耗补给（退款或回收获利时为负值），供前端渲染部署动作日志而无需合成负帧。
- **`OpeningFormation`（编队开局态与可组合变更）**：
  - `team: u32`、`placement_index: i32`、`formation_id?: u64`（进入战斗的编队对应 MCFR `formation_id`；本回合被回收的编队省略）、`kind: string`（单位语义键）；
  - `stance: Stance`（`{ x, z, width, depth, facing, level }`，单位 `cm` / 0.1 度；被回收编队保留回收前最后站位）；
  - `origin: "legacy" | "bought" | "reinforced" | "delivered" | "joined"`：编队来源（单回合 `layout`/`fight` 降级保留 `legacy`/`delivered`/`joined`）；
  - `moved_from?: Stance`：仅 `origin == "legacy"` 且最终位置或朝向/旋转相对回合开局发生净变化时存在（单回合输入由 `record_position`/`record_rotated` 推导；移出后移回原位原朝向则省略）；
  - `level_before?: i32`：仅本回合升级过（`stance.level > level_before`）时存在；
  - `recovered?: bool`：仅被本回合回收类部署技能回收时写出 `true`（含同回合获得/购买后立即回收的编队）；
  - `applied_skills?: { skill_key: string, kind: "redeployment" | "intensive_training" | "field_recovery" }[]`：本回合释放并作用于该编队的部署类战场技能；
  - `equipments?: { key: string, added_this_round?: bool }[]`：开战时穿戴的装备语义键列表与本回合新穿戴标记（空时省略）。
- **`RecoveredConstruction`**（被回收技能回收的地图防御建筑，已不在 `buildings` 中）：
  - `{ team, index, kind, x, z, width, depth, facing, segment_offsets: i64[], skill_key }`（世界坐标、`width`/`depth` 与分段偏移 `segment_offsets` 均为 `cm`）。
- **`NewContraption`**（本回合经 `release_contraption` 新放置的装置）：
  - `{ team, index, kind, x, z }`（坐标为 `cm`）。
- 战斗类战场技能的 `S(0)` 释放位置直接复用顶层 `deployments`，单位科技激活态直接复用顶层 `rosters`。

---

## 单位与复活实体

### `Unit`

每个出现在 `identities.json.units` 中的单位对应一条 `Unit` 记录，彻底消除阵营标量覆写与复活空窗定格：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id` | `u64` | 是 | MCFR `unit_id` |
| `kind` | `string` | 是 | `ModPack` 单位语义键（如 `"brawler"`、`"sniper"`、`"tank"`） |
| `level` | `u32` | 是 | 权威等级（来自 `identities.units[].level`，完整覆盖部署、召唤与衍生单位） |
| `original_team` | `u32` | 是 | 诞生时的原始阵营（来自 `identities.units[].original_team_id`，终身不变） |
| `origin` | `UnitOrigin` | 是 | 直接复用 MCFR `identities.units[].origin`（`deployed` / `summon` / `produced`） |
| `formation` | `u64` | 否 | 仅 `origin.kind == "deployed"` 时存在，指向 `formation_id` |
| `air` | `bool` | 是 | 开局初始是否为空中单位（来自首帧快照 `Domain::Air` 或目录默认域；战斗中受域切换影响由 `UnitSpan.domain` 记录） |
| `radius` | `i64` | 是 | 碰撞半径（`cm`） |
| `max_life` | `i32` | 是 | 全场最大观测生命上限（同帧生灭无快照单位取 `identities.units[].initial_max_life`） |
| `skills` | `SkillSlotMeta[]` | 是 | 按 `slot` 升序排列的权威技能槽位语义映射表 |
| `spans` | `UnitSpan[]` | 是 | 按 `from` 升序排列且互不重叠的连续存活生命段（常规单位 1 段，复活后多段，同帧生灭单位为空数组 `[]`） |
| `teams` | `TeamSpan[]` | 是 | 存活期间的实时阵营归属分段 `{ from, to, team }`（被策反或反策反时切段） |
| `attack_cycles` | `AttackCycle[]` | 否 | 全部技能槽位的攻击周期列表；空时省略 |
| `skill_states` | `SkillStateSpan[]` | 否 | 非 `idle` 的技能机状态区间；空时省略 |
| `skill_targets` | `SkillTargetSpan[]` | 否 | 各技能槽位非空 `attack_target` 稀疏区间；空时省略 |
| `skill_lock_targets` | `SkillTargetSpan[]` | 否 | 各技能槽位非空 `lock_target` 稀疏区间（供多目标/独立武器与护盾遮挡预瞄使用）；空时省略 |
| `lock_targets` | `TargetSpan[]` | 否 | 机身非空 `mech_lock_target` 稀疏区间；空时省略 |
| `preemptive` | `PreemptiveSpan[]` | 否 | 永久抢占技能激活与过渡区间；空时省略 |
| `tech_disabled` | `TickSpan[]` | 否 | 单位持有任意禁用科技类增益的连续闭区间 `{ from, to }`；空时省略 |
| `buffs` | `BuffSpan[]` | 否 | 活跃增益区间与逐帧层数；空时省略 |
| `controls` | `ControlSpan[]` | 否 | 阵营策反进度与施控源列表区间；空时省略 |
| `production_lines` | `ProductionLineTrack[]` | 否 | 单位自有常驻产兵时钟轨道；空时省略 |
| `underground` | `Underground` | 否 | 仅目录配置地底避障通道（活跃态含 `rvo_channel.kind == "subterranean"`）的钻地单位存在（与 `locomotion` 共享同一过渡分类器并映射为 `burrow`/`emerge`；无过渡时仍写出 `{"transitions": []}`）；非钻地单位省略 |
| `locomotion` | `Locomotion` | 否 | 仅目录配置 `UnitSpec.locomotion`（运动状态机模板引用或内联运动状态机）的单位存在，基于 `MotionState` 边沿（不依赖 `Visibility::Hide`）统一投影 `enter`/`exit` 过渡窗与缩放时长（无过渡时写出 `{"transitions": []}`）；无特殊运动能力时省略 |
| `fly_transitions` | `FlyTransition[]` | 否 | 仅激活空地切换科技（`flyTechDatas`）且发生电磁触发的垂直升空/降落过渡窗时存在；空时省略 |
| `custom_states` | `CustomStateSpan[]` | 否 | 声明式状态机（`behaviors`）的状态驻留区间 `{ machine, state, from, to }`（如 `siege_mode_fsm` 的 `entrenched` / `unpacking` / `mobile`）；空时省略 |

### `UnitSpan`（单段连续存活轨道）

每条 `UnitSpan` 覆盖闭区间 `[from, to]` 内连续不间断的存活帧（`len = to - from + 1`）：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `from`、`to` | `u32` | 是 | 本存活段首尾逻辑帧（闭区间） |
| `rebirth_count` | `u32` | 是 | 本段内的已完成复活次数（首段 `0`，首次复活后 `1`，依此类推） |
| `x`、`y`、`z` | `Track` | 是 | 世界坐标（`cm`） |
| `vx`、`vz` | `Track` | 是 | 水平速度矢量（`cm/s`，来自 MCFR `velocity`） |
| `body` | `Track` | 是 | 底盘朝向（0.1 度，`0..3600`） |
| `turret` | `Track` | 否 | 炮塔朝向（0.1 度）；无独立炮塔单位省略 |
| `weapon_rotations` | `WeaponRotationTrack[]` | 否 | 具备独立姿态的子武器旋转角轨道 `{ slot, weapon_index, rotation }`；空时省略 |
| `life` | `Track` | 是 | 当前生命值 |
| `max_life` | `Track` | 是 | 当前最大生命值 |
| `personal_shield` | `PersonalShieldTrack` | 否 | `{ energy, max_energy, active, enabled }`；从未启用个人护盾时省略 |
| `motion` | `Track` | 是 | MCFR `MotionState` 标签：`0=idle`, `1=moving`, `2=attacking`, `3=stopped`, `4=transitioning` |
| `move_speed` | `Track` | 是 | 当前有效移速（`cm/s`） |
| `domain` | `Track` | 否 | 逐帧空地域标签：`0=ground`, `1=air`；全段与 `Unit.air` 一致时省略 |
| `visibility` | `Track` | 否 | MCFR `Visibility` 标签：`0=normal`, `1=disappear`, `2=stealth`, `3=hide`；全段恒为 `0` 时省略 |
| `active` | `Track` | 否 | `0`/`1`；全段恒为 `1` 时省略 |
| `targetable` | `Track` | 否 | `0`/`1`；全段恒为 `1` 时省略 |
| `siege_elapsed` | `Track` | 否 | 活跃掘进计时（`ms`，非活跃帧为 `-1`）；全段无掘进时省略 |

### 技能槽位元数据与动作周期（`SkillSlotMeta`、`AttackCycle`、`SkillStateSpan`）

`Unit.skills[]` 严格镜像战斗运行时槽位排布（主槽子槽、并入主组的 `join_group` 槽位、以及按 `order` 升序排列的其余已解锁 `skill_slots`），每个槽位携带稳定声明键 `slot_id`、技能资产标识 `skill_slug` 与派生语义键 `skill_key`（主槽为 `"main"`，科技副槽取 `tech_key`，无科技副槽取 `slot_id`），彻底消除前端按数组下标猜测技能的做法：

```text
SkillSlotMeta = {
  slot                       : u16,
  slot_id                    : string,       // 宿主 skill_slots 中的槽位键
  subslot_index              : u16,          // 同槽位展开后的 0-based 子槽序号
  skill_slug                 : string,       // data/skills.json 中的技能资产键
  skill_key                  : string,       // 派生语义键（"main" / tech_key / slot_id）
  tech_key?                  : string,       // 来源科技语义键；主槽与常驻槽省略
  role                       : "main" | "extra",
  delivery_kind              : "projectile" | "instant" | "laser" | "control_beam" | "sweep" | "gate_production",
  scheduling                 : "primary" | "independent" | "join_group" | "side_arm" | "transient_preemptive" | "fsm_controlled",
  cadence_gate?              : "around_enemy_count",
  self_destruct?             : bool,         // 仅 true 时写出（on_cast.self_destruct）
  melee                      : bool,
  weapon_layout              : "single" | "group" | "standalone",
  fusillade?                 : bool,         // 仅 true 时写出（齐射型组武器）
  preemptive?                : bool,         // 仅 true 时写出（永久接管技能）
  preemptive_duration_ticks? : u32,          // 非零时写出（永久接管过渡帧数）
  emp_immune?                : bool,         // 仅 true 时写出（免疫电磁禁用）
  weapon_indices             : i32[],        // 该子槽绑定的武器挂点下标列表
  timing                     : {
    prepare_ms      : u32,       // 目录默认蓄力/预热时长（ms）
    attack_point_ms : u32,       // 目录默认攻击前摇（ms）
    backswing_ms    : u32,       // 目录默认攻击后摇（ms）
    cooling_ms      : u32        // 目录默认冷却时长（ms）
  }
}
```

渲染宿主可直接按以下约定消费 `SkillSlotMeta`：

- 通过 `(Unit.kind, SkillSlotMeta.skill_key)` 与当前激活的科技语义键查 [`assets/manifest.json`](../modpack/pack.md#视觉与本地化资产清单assets)，解析模型挂点、动作与 VFX；
- 攻速动画倍率结合 `timing` 与 `AttackCycle.interval_ticks` 动态缩放；
- 多武器非投射物槽位（`weapon_indices.length > 1`）：`laser` / `control_beam` 对全部 `weapon_indices` 并发出束，近战 `instant` 按 `AttackCycle.sequence % weapon_indices.length` 交替触发；`group` / `standalone` 多目标技能已拆分为独立子槽并各自持有唯一 `weapon_indices`。

`AttackCycle` 直接由 MCFR 技能状态机边沿与事件流提取，不依赖单位类型硬编码：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `slot` | `u16` | 是 | 对应 `Unit.skills[slot]`，渲染层据此零冗余解析 `slot_id` / `skill_slug` / `skill_key` / `tech_key` / `role` / `delivery_kind` / `timing` |
| `sequence` | `u32` | 是 | 该槽位全场单调递增攻击序号（`0, 1, 2, ...`，不因切换目标或重入 `Attack` 态归零） |
| `start_tick` | `u32` | 是 | 本次攻击起手帧（进入 `Attack` 且 `attack_count` 递增或重入的逻辑帧） |
| `impact_tick` | `u32` | 否 | 离开前摇进入攻击结算的逻辑帧（`AttackPhase::Attacking` 首帧、瞬发进入 `After` 帧或首次释弹/直接命中）；前摇被打断时省略 |
| `attacking_end_tick` | `u32` | 否 | 多帧持续 `AttackPhase::Attacking`（如扫射、连射弹幕）的末帧（`attacking_end_tick > impact_tick`）；单帧瞬发命中时省略 |
| `end_tick` | `u32` | 是 | 后摇完成或被打断退出的末帧（闭区间 `start_tick <= end_tick`） |
| `interval_ticks` | `u32` | 是 | 起手帧的 MCFR `current_attack_interval`（供渲染层按实际攻速动态缩放动画速率） |
| `attack_index` | `u32` | 是 | 起手帧的 MCFR `attack_count`（`>= 0`，对应当前锁定目标内的连续入攻计数，供递增型光束阶数使用） |
| `target` | `ObjectRef` | 否 | 起手帧的 MCFR `attack_target`（供渲染层读取目标距离与空地域） |
| `cancelled` | `bool` | 否 | 仅在本周期未完成攻击释放即被打断（阵亡、禁用或离开 `Attack` 态）时写出 `true`；正常完成时省略 |
| `sweep` | `SweepStroke` | 否 | 仅 `delivery_kind == "sweep"` 的周期存在：运行时扫射几何 `{ start: [x, z], end: [x, z], width, duration_ticks, targets_air?, crosses_shields? }`（坐标与宽度为 `cm`）；优先采信帧流中的扫射几何观测事件，缺失时按规则包配置兼容推导 |

`SkillStateSpan` 记录全部非 `idle` 的技能槽状态（`status` 取值：`"disabled"`、`"prepare"`、`"attack"`、`"cooling"`、`"reloading"`、`"lock"`），采用闭区间 `{ slot, status, from, to }`，完整保留蓄力、装弹、过热、抢占锁定与禁用区间。

`PreemptiveSpan = { slot: u16, skill_key: string, from: u32, to: u32, duration_ticks: u32, ready_tick?: u32 }` 记录永久抢占技能（`SkillSlotMeta.preemptive == true`）从主技能进入 `Lock`（`from`）直至该存活段结束（`to`）的活跃区间；`duration_ticks` 为目录声明的标称切换时长（零延迟瞬时切换为 `0`），`[from, ready_tick)` 为实际观测到的姿态切换过渡窗（`ready_tick == from` 表示零延迟即时切换，过渡未完成即阵亡或终局时省略 `ready_tick`）。

### 增益、策反、产兵与自定义状态子结构

- `BuffSpan = { key?: string, data: BuffDataRef, source?: ObjectRef, source_team: u32, from: u32, to: u32, duration: i32, stacks: Track }`：对连续帧保持同 `(data, source, source_team, occurrence)` 的活跃增益归并，保留逐帧 `stacks`；其中 `data` 直接复用 [`mcfr.md`](../mcfr/mcfr.md) 的 `BuffDataRef`（`{ kind: BuffDataKind, id: u32 }`），`key` 为规则包解析出的增益或科技语义键（无对应语义键时省略）。
- `TickSpan = { from: u32, to: u32 }`：用于 `Unit.tech_disabled`，标记单位受任意禁用科技增益影响的连续闭区间。
- `ControlSpan = { from: u32, to: u32, progress: Track, sources: ObjectRef[] }`：按连续同 `sources` 集合分段，保留逐帧策反进度 `progress`（翻边阈值为当前 `life`，血条叠加进度比例为 `progress / max_life`）。控制光束的显隐由施法者的 `skill_states` 与 `skill_targets` 驱动。
- `ProductionLineTrack = { source_key: string, from: u32, to: u32, counter: Track }`：保留单位自有产兵线逐帧计数 `interval_time_counter`，以产兵来源（科技或装备语义键 `source_key`）标识。
- `Underground = { transitions: UndergroundTransition[] }`：`UndergroundTransition = { kind: "burrow" | "emerge", from: u32, to: u32, duration: u32 }`，占用地底 RVO 通道（`rvo_channel.kind == "subterranean"`）单位的兼容投影，与 `Locomotion` 共享同一过渡分类器。
- `Locomotion = { transitions: LocomotionTransition[] }`：`LocomotionTransition = { kind: "enter" | "exit", from: u32, to: u32, duration: u32 }`，记录所有声明 `UnitSpec.locomotion` 单位（含全程可见自定义运动）的进入与退出过渡窗，并按宿主导出动作自动叠加入/出过渡缩放倍率。
- `FlyTransition = { kind: "ascend" | "descend", from: u32, to: u32, duration: u32 }`：记录激活空地切换科技的单位在电磁禁用生效（逻辑延迟 `duration` 后跃迁）与电磁解除（逻辑立即回切并开始 `duration` 过渡）时的垂直空域过渡窗 `[from, to)`。
- `CustomStateSpan = { machine: string, state: string, from: u32, to: u32 }`：声明式自定义状态机（`behaviors`）在闭区间 `[from, to]` 内驻留的状态名称，供渲染宿主按 `assets/manifest.json` 映射表现。

### `Rebirth`（复活等待任务）

来自 `rebirths.parquet`，按 `unit_id` 归组，每段连续等待任务对应一条 `RebirthSpan`（与对应 `Unit.spans` 的帧区间严格互斥）：

```text
Rebirth = {
  unit_id : u64,
  spans   : RebirthSpan[]
}

RebirthSpan = {
  from           : u32,
  to             : u32,
  team           : u32,                // 预计复活目标阵营
  duration       : i32,                // 任务总帧数
  x, y, z        : Track,              // 预计复活坐标 (cm)
  action         : Track,              // 0=standing, 1=following, 2=rebirthing
  elapsed        : Track,              // 已流逝帧数 0..duration
  follow_targets : FollowTargetSpan[]  // 空数组时省略；{ from, to, unit_id }
}
```

---

## 建筑、投射物、护盾、地形与部署技能

### `Building`

身份归属（`category`、`kind`、`group`、`recorder_id`）全部直读 `identities.json.buildings`，零坐标启发式：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id` | `u64` | 是 | MCFR `building_id` |
| `team` | `u32` | 是 | 所属阵营 |
| `category` | `"tower" \| "construction" \| "interceptor"` | 是 | 来自 `identities.buildings[].kind` |
| `kind` | `string` | 是 | 来自 `identities.buildings[].name` 的语义键（如 `"energy_tower"`、`"defensive_wall"`、`"interceptor"`） |
| `group` | `i32` | 否 | 来自 `construction_index` 或 `contraption_index`（多节建筑共享同一 `group`） |
| `recorder_id` | `u64` | 否 | 来自 `identities.buildings[].recorder_id`（与 `statistics` 精确关联） |
| `x`、`y`、`z`、`width`、`depth` | `i64` | 是 | 世界坐标与包围盒尺寸（`cm`） |
| `max_life` | `i32` | 是 | 最大生命 |
| `from`、`to` | `u32` | 是 | 存活闭区间 |
| `life` | `Track` | 是 | 逐帧生命值 |
| `available` | `Track` | 否 | `0`/`1`；全段恒为 `1` 时省略 |
| `targetable` | `Track` | 否 | `0`/`1`；全段恒为 `1` 时省略 |
| `weapon_rotations` | `WeaponRotationTrack[]` | 否 | 来自 `BuildingState.skill.weapons[].rotation`；空时省略 |
| `lock_targets` | `TargetSpan[]` | 否 | 来自 `BuildingState.skill.lock_target`；空时省略 |

### `Projectile`

身份与装置导弹归属直读 `identities.json.missiles` 与 `ProjectileReleased` 事件：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id` | `u64` | 是 | MCFR `projectile_id` |
| `team` | `u32` | 是 | 投射物所属阵营 |
| `owner` | `ObjectRef` | 否 | 发射者引用（无主装置导弹省略） |
| `target` | `ObjectRef` | 否 | 目标引用 |
| `skill_slot` | `u16` | 否 | 发射技能槽位（来自 `ProjectileReleased`，对应 `owner` 的 `Unit.skills[slot]`） |
| `weapon_index` | `i32` | 否 | 发射武器下标（来自 `ProjectileReleased`） |
| `kind` | `string` | 否 | 仅当 `id` 位于 `identities.missiles` 时为 `"missile"` |
| `contraption_index` | `i32` | 否 | 装置导弹来源索引（来自 `identities.missiles`） |
| `fired_tick` | `u32` | 是 | 发射逻辑帧（来自 `ProjectileReleased`，缺失时退回 `from`） |
| `from`、`to` | `u32` | 是 | 飞行快照闭区间 |
| `move_range` | `i64` | 是 | 固化射程上限（`cm`） |
| `max_life` | `i32` | 是 | 可拦截投射物最大生命（不可拦截为 `0`） |
| `x`、`y`、`z` | `Track` | 是 | 逐帧逻辑质心世界坐标（`cm`） |
| `life` | `Track` | 否 | 可拦截投射物逐帧生命；`max_life == 0` 时省略 |
| `target_x`、`target_y`、`target_z` | `Track` | 是 | 逐帧缓存目标位置（`cm`，来自 `cached_target_position`） |

### `Shield`

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id`、`team` | `u64` / `u32` | 是 | MCFR `shield_id` 与只读阵营 |
| `source` | `ShieldSourceKind` | 是 | `"contraption"` / `"commander_skill"` / `"owner_advanced"` / `"spawned_temporary"` |
| `origin` | `ShieldOrigin` | 是 | 直接复用 `identities.shields[].source` |
| `owner` | `ObjectRef` | 否 | 仅携带盾非空 |
| `round_policy` | `ShieldRoundPolicy` | 是 | 回合结束策略 |
| `from`、`to` | `u32` | 是 | 快照闭区间 |
| `x`、`z`、`radius`、`energy`、`max_energy`、`active` | `Track` | 是 | 球心（`cm`）、半径（`cm`）、能量与活跃态（`0`/`1`） |
| `enabled` | `Track` | 否 | 仅携带盾控制器存在（`0`/`1`，反映禁用状态） |
| `recover_due_tick` | `Track` | 否 | 再生屏障恢复目标帧（无冷却或恒为 `null` 时省略，非空轨道中 `0` 表示当前无恢复帧） |

### `Terrain`

- `Terrain = { id: u64, team?: u32, origin: TerrainOrigin, remaining_rounds?: u32, lifetime_ticks?: i32, frames: TerrainFrame[] }`：
  - `origin` 直接复用 `identities.terrains[].origin`；
  - `frames[]` 为形态不变帧合并后的闭区间 `{ from, to, kind, x, z, radius, grid }`，网格位图已解除 MCFR 转置为世界坐标行序（`rows[z]` 的第 `x` 位代表格子 `(x, z)`）。

### `Deployment`

- `Deployment = { skill_id?: u64, team: u32, ordinal: usize, key: string, geometry: "line" | "circle" | "path", x0: i64, z0: i64, x1: i64, z1: i64, radius: i64, start_ms: i64, interval_ms: i64, count: u32, path?: [i64, i64][], trigger_tick?: u32 }`：
  - `key` 为战场技能语义键；
  - `skill_id` 仅作为与 `events` 中 `battle_skill_resolved.skill_id` 关联的运行时实例 ID，与 `trigger_tick` 一同直读自 `identities.json.skills[]`；
  - 所有战场技能的实际落地与护盾截停均由 `events` 中的 `battle_skill_resolved` 权威驱动。

---

## 实时编队经验与战损统计

### `FormationTrack`（`formations`）

对齐 `identities.json.formations`、`formations.parquet` 与 `meta.json.settlement.formations`，供任意帧展示编队实时升级进度条与战后经验终值：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `formation_id` | `u64` | 是 | 编队实例 ID（`1..=D`） |
| `team` | `u32` | 是 | 所属原始阵营 |
| `placement_index` | `i32` | 是 | `layout.json` 对应阵营 `units[].index` |
| `kind` | `string` | 是 | 目录单位语义键 |
| `level` | `u32` | 是 | 开局编队等级 |
| `members` | `u64[]` | 是 | 按槽位序排列的 `unit_id` 列表 |
| `from`、`to` | `u32` | 是 | 快照闭区间 |
| `experience` | `Track` | 是 | 逐帧累计经验（0.01 经验；MCFR `-1.0` 哨兵规范化为 `0`） |
| `max_experience` | `i64` | 是 | 满槽经验上限（0.01 经验，恒为正整数） |
| `settled_experience` | `i64` | 是 | `meta.json.settlement` 截断后的战后累计整数经验（负哨兵记为 `0`） |

### `StatisticTrack`（`statistics`）

对齐 `statistics.parquet`，按 `(team, recorder, recorder_id)` 组织，供任意帧渲染实时伤害、实伤、击杀与承伤排行榜：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `team` | `u32` | 是 | 统计归属阵营 |
| `recorder` | `RecorderKind` | 是 | `"formation"` / `"construction"` / `"unit"` |
| `recorder_id` | `u64` | 是 | `formation_id` / 建筑组合 `recorder_id` / 独立 `unit_id` |
| `from`、`to` | `u32` | 是 | 统计行出现闭区间（部署编队与建筑自 `0` 起，无编队单位自首次触发统计起） |
| `damage` | `Track` | 是 | 累计减伤后伤害 |
| `damage_real` | `Track` | 是 | 累计实扣生命与个人护盾能量 |
| `kills` | `Track` | 是 | 累计击杀数 |
| `damage_taken` | `Track` | 是 | 累计承受伤害 |

---

## 迁移事件流（`events`）

每条 `TimelineEvent` 严格 1:1 映射自 MCFR `events.parquet` 的一行，保持原帧内 `(tick, ordinal)` 顺序：

```text
TimelineEvent = {
  tick        : u32,
  ordinal     : u32,
  subject     : ObjectRef | null,      // 缺省省略
  source      : ObjectRef | null,      // 缺省省略
  source_team : u32 | null,            // 缺省省略
  target      : ObjectRef | null,      // 缺省省略
  kind        : string,                // 15 种 MCFR EventKind 之一（snake_case）
  ...payload                           // 对应事件载荷（坐标/半径量化为 cm）
}
```

15 种 `kind` 及载荷字段：

| `kind` | 载荷字段 | 说明 |
| --- | --- | --- |
| `projectile_released` | `skill_slot?: u16`, `weapon_index?: i32`, `splash?: i64` | `splash` 为当帧发射技能非零溅射半径（`cm`） |
| `projectile_removed` | `x, y, z: i64`, `intercepted?: bool`, `absorbed_by?: ObjectRef` | `intercepted` 为 `false` 时省略 |
| `damage` | `amount: i32`, `skill_slot?: u16`, `splash?: i64` | 仅非投射物技能命中携带非零 `splash`（`cm`） |
| `healing` | `amount: i32` | 正值显示治疗量 |
| `unit_created` | `x, y, z: i64`, `team: u32`, `unit_key: string` | 战斗帧内新单位创建（解析为单位语义键） |
| `unit_died` | `x, y, z: i64`, `reason: UnitDeathReason`, `explosion_radius?: i64` | 保留全部 MCFR 死因枚举标签；触发自爆或亡语爆炸时附带含碰撞半径的爆炸半径（`cm`） |
| `building_destroyed` | `x, y, z: i64`, `reason: BuildingDestroyedReason` | 保留 `combat` / `team_defeated` |
| `unit_team_changed` | `previous_team: u32`, `new_team: u32` | 策反或反策反阵营切换 |
| `shield_created` | `x, y, z: i64`, `team: u32`, `source_kind: ShieldSourceKind` | 战场护盾创建 |
| `shield_destroyed` | `x, y, z: i64`, `reason: ShieldDestroyedReason` | 保留耗尽/宿主阵亡等原因 |
| `terrain_created` | `x, y, z: i64`, `radius: i64`, `team?: u32`, `terrain_type: TerrainType` | 动态地形创建 |
| `terrain_removed` | `x, y, z: i64`, `reason: TerrainRemovedReason` | 动态地形移除 |
| `buff_applied` | `buff_key?: string`, `buff_id: u32`, `duration: i32` | 增益新施加或刷新；`buff_key` 为目录解析语义键 |
| `buff_removed` | `buff_key?: string`, `buff_id: u32`, `reason: BuffRemovedReason` | 增益移除 |
| `battle_skill_resolved` | `skill_id: u64`, `team: u32`, `layout_ordinal: u32`, `sub_index: u32`, `x, y, z: i64`, `radius: i64`, `interrupted_by?: ObjectRef` | 战场技能子效果落地或护盾截停结算 |

---

## 规范形式

两份从同一 MCFR 帧流（与相同对局上下文）构建的 `Timeline` 必须产出字节等价的序列化结果，各集合按以下规范序排列：

| 集合 | 规范顺序 |
| --- | --- |
| `units` | 按 `id` 严格升序 |
| `Unit.skills` | 按 `slot` 严格升序 |
| `Unit.spans`、`Unit.teams`、`Unit.lock_targets`、`Unit.controls`、`Unit.tech_disabled` | 按 `from` 严格升序 |
| `Unit.attack_cycles` | 按 `(start_tick, slot, sequence)` 升序 |
| `Unit.skill_states`、`Unit.skill_targets`、`Unit.skill_lock_targets` | 按 `(slot, from)` 严格升序 |
| `Unit.preemptive` | 按 `(from, slot)` 严格升序 |
| `Unit.buffs` | 按 `(from, data.kind, data.id, source_team, source)` 升序 |
| `Unit.production_lines` | 按 `(source_key, from)` 严格升序 |
| `Unit.underground.transitions`、`Unit.locomotion.transitions`、`Unit.fly_transitions` | 按 `from` 严格升序 |
| `Unit.custom_states` | 按 `(machine, from, state)` 严格升序 |
| `UnitSpan.weapon_rotations`、`Building.weapon_rotations` | 按 `(slot, weapon_index)` 严格升序 |
| `rebirths` | 按 `unit_id` 严格升序；内层 `spans` 与 `follow_targets` 按 `from` 升序 |
| `buildings` | 按 `id` 严格升序 |
| `projectiles` | 按 `id` 严格升序 |
| `shields` | 按 `id` 严格升序 |
| `terrains` | 按 `id` 严格升序；内层 `frames` 按 `from` 严格升序 |
| `deployments` | 按 `(team, ordinal)` 严格升序 |
| `formations` | 按 `formation_id` 严格升序 |
| `statistics` | 按 `(team, recorder, recorder_id)` 严格升序 |
| `events` | 按 `(tick, ordinal)` 严格升序 |
| `score_sources` | 按 `unit` 严格升序 |
| `opening.formations` | 按 `(team, placement_index)` 严格升序；内层 `applied_skills` 按 `(kind, skill_key)` 升序 |
| `opening.recovered_constructions` | 按 `(team, index)` 严格升序 |
| `opening.new_contraptions` | 按 `(team, index)` 严格升序 |
| `opening.sides[].unlocked_units` | 按字典序严格升序去重 |

---

## 排除字段

以下字段被有意排除出 `Timeline` 格式契约，分别交由规则包目录、资产清单或下游渲染宿主承担：

1. **视觉资产与多语言展示文案**：任何展示名称（`name`）、技能/军官效果说明文案（`effect`、`summary`、`codex`）、图标键、3D 模型路径、局部枪口/喷口挂点坐标、骨骼动画时序、粒子颜色与首帧标注视觉样式均不进入 `Timeline`，统一由 [`ModPack` 资产与本地化清单](../modpack/pack.md#视觉与本地化资产清单assets)与渲染宿主通过语义键关联提供。
2. **完整 Q32.32 原始精度与内容哈希**：`Timeline` 服务于回放渲染与交互检视，采用厘米/0.1 度整数与差分游程编码；精确位级比对与防篡改校验始终由 MCFR 原始容器承担（见 [`mcfr.md`](../mcfr/mcfr.md)）。
3. **MCFR 内部碰撞与调度细节**：`ProjectileState.spawn_containing_shields`、`ProjectileState.cached_target_radius`、`ShieldState.active_order`、`ShieldControllerState.energy_record`、`TerrainState.applications` 逐体周期时钟、`BuffState.elapsed`/`step`、静态配置属性（攻距/射速表/碰撞开关）——后者统一从 `catalog` 导出读取，避免在每份回放时间轴中冗余重复。
4. **路径航点运行态队列**：MCFR 不记录路径引导的实时航点完成状态；`Timeline` 仅在 `deployments` 中输出规范路径几何，路径指示器淡出时机由渲染宿主自行决定。
5. **外部诊断探针**：外部录制器采集的内部求解诊断探针存放于独立旁路目录，既不进入 MCFR 容器也不进入回放 `Timeline`。

---

## 待决问题

1. **二进制零拷贝 IPC 编码**：当单回合满编时间轴的 JSON 传输与解析超过交互预算时，是否应新增 JSON 头配连续 `TypedArray` 二进制池的混合封装格式，而非维持纯 JSON 传输？
2. **自定义皮肤/资产叠层选择透传**：多端共享回放会话声明首选皮肤叠层时，皮肤叠层标识应仅保留在宿主会话配置中，还是允许在会话元数据中作为可选视觉提示透传？
