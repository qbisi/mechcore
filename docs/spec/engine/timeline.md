# Mechcore 时间轴格式规范（Timeline）

## 范围

本契约定义 `mechcore-engine`（`crates/engine/src/timeline`）输出的回放时间轴文档 **`Timeline`**（`schema: "mechcore.timeline"`）的权威 JSON 结构、单位量化规则、MCFR 投影语义与规范形式，涵盖：

- 录制级元数据、场地边界、部署区与开战首帧 `S(0)` 语义状态（`field`、`regions`、`opening`）；
- 双边核心、单位清单、战场技能槽与幸存者归因（`cores`、`rosters`、`arsenals`、`score_sources`）；
- 以对象为中心转置后的逐帧轨道与稀疏区间：`units`（含多段存活生命、阵营切换、技能槽位元数据、攻击动作周期、技能状态机、独立武器转角、增益、策反进度与产兵时钟）、`rebirths`、`buildings`、`projectiles`、`shields`、`terrains`；
- 战场技能部署元数据与原生触发帧（`deployments`）；
- 实时编队经验轨道（`formations`）与实时战损/击杀统计轨道（`statistics`）；
- 与 MCFR 15 种离散迁移事件无损对齐的统一事件流（`events`），以及可选的原生姿态仪表盘通道（`clips`、`UnitSpan.pose`）。

与兄弟契约的分工：

- [`mcfr.md`](../mcfr/mcfr.md)：定义权威录制的逐帧表、身份清单（`identities.json`）、事件表与结算（`Settlement`）；`Timeline` 的所有战斗实体、身份归属、状态机与事件严格投影自 MCFR，绝不另建启发式归属或独立事件语义；
- [`engine.md`](engine.md)：定义生成 `Timeline` 的 Rust 门面入口（`prepare_session`、`compute_round`、`timeline_from_recording`）与错误分类；
- [`layout.md`](../document/layout.md)、[`match.md`](../document/match.md)、[`state.md`](../document/state.md)：定义战前布局、对局开局态与部署动作（`opening`、`rosters`、`arsenals`、`cores` 的经济与历史价格来源）。

### 引擎层与渲染宿主层的职责分层

本规范在 `mechcore`（规则与逻辑层）与上层渲染应用（如 `mechbench` 桌面客户端）之间划定明确边界：

- **`mechcore`（本规范覆盖）**：输出与 MCFR 同源的逻辑事实与静态目录语义——实体权威 ID、逻辑坐标/速度/朝向、技能槽位到目录 `skill_id` / `tech_id` / `weapon_index` 的确定性映射、由 `EnabledSkill` 状态机直接提取的攻击周期（`AttackCycle`）与非攻击态区间（`SkillStateSpan`）、独立武器逻辑旋转角（`WeaponRotationTrack`）、实时经验与战损统计、15 种完整事件，以及开战首帧 `S(0)` 的纯语义部署净变更（`opening`）；
- **渲染宿主层（不在本规范内）**：以 `(unit_type, skill_id, weapon_index)` 为权威查表键，维护模型局部 3D 枪口/喷口挂点坐标（`barrels`）、枪管交替/并发策略、骨骼动画关键帧与混合树参数（例如沙虫近战距离混合上限 `attackMaxDistance`、犀牛挥锯/旋风旋转 Clip、视觉弹道抛物线与粒子特效），并自主解析 `opening`、`rosters` 与 `deployments` 决定 `S(0)` 首帧标注的视觉样式（虚线框颜色、升级徽章、金色科技高亮、回收虚化透明度、淡出与开关控制）。任何模型美术参数、局部挂点偏移或皮肤/标注表现变更均只发生在渲染宿主层，不改动本契约。

---

## 公共编码与量化约定

### 坐标系与数值量化

所有空间与角度值均从 MCFR 的 Q32.32 定点数按最近整数四舍五入量化为有符号 64 位整数（`scaled(raw, scale) = (raw * scale + 2^31) >> 32`）：

| 物理量 | 单位 | 换算关系 | 说明 |
| --- | --- | --- | --- |
| 坐标、长度、半径、尺寸 | 厘米（`cm`） | `raw_q32 * 100` | Unity 左手 Y 轴朝上：`+x` 向右、`+z` 向北、`+y` 向上 |
| 速度 | 厘米/秒（`cm/s`） | `raw_q32 * 100` | 对应 MCFR `velocity`、`move_speed` |
| 朝向与旋转角 | 0.1 度（`0..3600`） | `(raw_q32 * 10).rem_euclid(3600)` | `0` 指向 `+z`，顺时针 `900` 指向 `+x` |
| 经验（实时轨道） | 0.01 经验（`centi-exp`） | `max(0, raw_q32) * 100` | MCFR 负值哨兵 `-1.0` 规范化为 `0` |
| 时间（部署配置） | 毫秒（`ms`） | `raw_q32 * 1000` | 用于 `Deployment` 的延迟/间隔与 `siege_elapsed` |
| 逻辑帧 | 1-based `u32` | `1..=ticks` | 帧率由 `ticks_per_second` 给出（固定 `20`） |
| 动画归一化时间 | 千分之一周期 | `round(normalized_time * 1000)` | 仅用于可选 `UnitSpan.pose.time` |

### 区间端点约定

- **采样闭区间 `[from, to]`**：所有直接对应 MCFR 逐帧状态表的对象与区间（`UnitSpan`、`TeamSpan`、`TargetSpan`、`SkillTargetSpan`、`SkillStateSpan`、`BuffSpan`、`ControlSpan`、`ProductionLineTrack`、`RebirthSpan`、`FollowTargetSpan`、`Building`、`Projectile`、`Shield`、`TerrainFrame`、`FormationTrack`、`StatisticTrack`）一律采用**双端闭区间** `from <= to`，覆盖逻辑帧 `from..=to`，轨道长度为 `to - from + 1`。
- **攻击周期 `[start_tick, end_tick]`**：`AttackCycle` 采用双端闭区间 `start_tick <= end_tick`（瞬发单帧攻击满足 `start_tick == impact_tick == end_tick`）。
- **钻地过渡区间 `[from, to)`**：`UndergroundTransition` 采用左闭右开区间 `from < to`，观测帧数为 `to - from`，完整过渡时长由 `duration`（逻辑帧数）给出。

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

---

## 顶层结构（`Timeline`）

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `schema` | `string` | 是 | 固定 `"mechcore.timeline"` |
| `game_build` | `string` | 是 | 录制对应的构建标识（必等于 `GAME_VERSION`） |
| `producer` | `"game" \| "simulator"` | 是 | 录制生产者 |
| `round` | `i32` | 是 | 战斗回合号 |
| `ticks` | `u32` | 是 | 终止逻辑帧号（`>= 1`，对应 `S(1)..S(ticks)`） |
| `ticks_per_second` | `u32` | 是 | 每秒逻辑帧数（固定 `20`） |
| `cores` | `[Core, Core]` | 是 | 蓝方（下标 `0`）与红方（下标 `1`）核心血量、补给、指挥官与能量塔卡面 |
| `rosters` | `[RosterEntry[], RosterEntry[]]` | 是 | 双方部署单位清单与科技激活/价格信息 |
| `arsenals` | `[Arsenal, Arsenal]` | 是 | 双方战场技能槽与未装备物品栏 |
| `score_sources` | `ScoreSource[]` | 是 | 终帧幸存单位对核心扣血的逐体归因（空数组表示无归因或归因降级） |
| `field` | `{ half_width: i64, half_depth: i64 }` | 是 | 包覆六个部署区、开局部署态（含移动前原位与被回收对象）与全场实体外加 25 米边距的画布半宽与半深（`cm`） |
| `regions` | `DeploymentRegion[]` | 是 | 双方主区与两侧翼共 6 个部署矩形区域（世界坐标 `cm`） |
| `opening` | `Opening` | 是 | 开战首帧（逻辑第 `0` 帧 `S(0)`）的部署态快照与本回合净生效操作语义 |
| `units` | `Unit[]` | 是 | 全部战斗单位（含开局部署、召唤、衍生及同帧生灭单位） |
| `rebirths` | `Rebirth[]` | 是 | 处于复活等待任务中的单位轨迹（来自 `rebirths.parquet`；无复活时为空数组） |
| `buildings` | `Building[]` | 是 | 双方双塔、防御建筑与拦截器装置 |
| `projectiles` | `Projectile[]` | 是 | 曾进入 `projectiles.parquet` 的全部飞行投射物 |
| `shields` | `Shield[]` | 是 | 全部战场球形护盾（来自 `shields.parquet` 与 `identities.shields`） |
| `terrains` | `Terrain[]` | 是 | 全部动态战场地形（来自 `terrains.parquet` 与 `identities.terrains`） |
| `deployments` | `Deployment[]` | 是 | 本回合释放的指挥官战斗类战场技能部署几何与原生 `skill_id`/`trigger_tick` |
| `formations` | `FormationTrack[]` | 是 | 全部开局部署编队的逐帧经验与战后结算经验（来自 `formations.parquet`、`identities.formations` 与 `meta.json.settlement`） |
| `statistics` | `StatisticTrack[]` | 是 | 逐帧累计战损、实伤、击杀与承伤统计（来自 `statistics.parquet`） |
| `events` | `TimelineEvent[]` | 是 | 与 MCFR `events.parquet` 1:1 对应的完整 15 类离散迁移事件流 |
| `clips` | `string[]` | 否 | 可选 `unit_pose` 仪表盘通道的动画 Clip 名称表；空时省略 |

---

## 核心、清单、技能栏与开战首帧（`opening`）

### `Core`、`Officer`、`TowerCards`、`ScoreSource`

- `Core = { name: string, begin: i32 | null, maximum: i32 | null, damage: i32, supply: i32, officers: Officer[], tower_cards: TowerCards }`：
  - `damage` 取自 `settlement.teams[1 - team].score`；独立 `layout` / `fight` 会话按约定将双边 `begin = 1`、`maximum = 1` 以便展示结算伤害，直接调用 `timeline_from_recording` 且未附带对局核心历史时 `begin`、`maximum` 为 `null`；
  - `officers[]` 为 `{ id: i32, name: string, effect?: string }`，引擎仅填入当前目录的 `id` 与官方名称 `name`（`effect` 为空时省略）；
  - `TowerChoice = { id: i32, name: string, active: bool, activated_this_round?: bool, supply: i32 }`：`activated_this_round` 仅在本回合新激活时写出 `true`（单回合输入省略）。
- `ScoreSource = { unit: u64, team: u32, score: i64, x: i64, y: i64, z: i64 }`：按终帧存活单位归因的得分与终帧位置（`cm`），双边合计校验等于 `settlement.teams[team].score`。
- `RosterEntry = { kind: string, count: usize, count_before?: usize, investment_supply: i64, techs: RosterTechnology[] }`：每条 `RosterTechnology` 携带 `active` 与 `activated_this_round`，渲染宿主可直接据此在编队框上区分回合前已激活科技与本回合新激活科技。
- `Arsenal = { skills: SkillSlot[], equipment: HeldItem[] }`：部署结束后的技能栏冷却/释放状态与未穿戴装备库存。

### `Opening`（逻辑首帧 `S(0)` 与本回合净操作语义）

战斗轨道（`units`、`buildings`、`shields`、`terrains`、`events` 等）严格与 MCFR 对齐自第 `1` 帧开始，不捏造合成帧；`opening` 专门延拓补充逻辑第 `0` 帧（`S(0)`）的部署态与本回合净生效操作，供渲染宿主在 `t = 0` 自由解析呈现：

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
  - `reinforce_choice?: { kind: "card", id: i32 } | { kind: "refund", amount: i32 }`：本回合增援选牌或拿补给决策；
  - `unlocked_units?: string[]`：本回合新解锁的单位 slug 列表；
  - `tower_strengthen_levels?: i32[]`：开战时双塔强化等级 `[energy_tower, research_center]`（全 `0` 省略）；
  - `tower_strengthened?: i32[]`：本回合双塔净提升等级（全 `0` 省略）；
  - `actions?: OpeningAction[]`：本回合该侧按决策顺序记录的部署操作条目（仅 `match` 回合存在；空时省略）。每条为 `{ type, name?, unit?, tech?, placement_index?, level?, flank?, supply, spent }`，其中 `spent` 为本次动作消耗补给（退款或回收获利时为负值），供前端渲染部署动作日志而无需合成 `lead_in` 负帧。
- **`OpeningFormation`（编队开局态与可组合变更）**：
  - `team: u32`、`placement_index: i32`、`formation_id?: u64`（进入战斗的编队对应 MCFR `formation_id`；本回合被回收的编队省略）、`unit_type: u32`、`kind: string`；
  - `stance: Stance`（`{ x, z, width, depth, facing, level }`，单位 `cm` / 0.1 度；被回收编队保留回收前最后站位）；
  - `origin: "legacy" | "bought" | "reinforced" | "delivered" | "joined"`：编队来源（单回合 `layout`/`fight` 降级保留 `legacy`/`delivered`/`joined`）；
  - `moved_from?: Stance`：仅 `origin == "legacy"` 且最终位置或朝向/旋转相对回合开局发生净变化时存在（单回合输入由 `record_position`/`record_rotated` 推导；移出后移回原位原朝向则省略）；
  - `level_before?: i32`：仅本回合升级过（`stance.level > level_before`）时存在；
  - `recovered?: bool`：仅被本回合 `field_recovery` 回收时写出 `true`（含同回合获得/购买后立即回收的编队）；
  - `applied_skills?: { skill_id: i32, kind: "redeployment" | "intensive_training" | "field_recovery" }[]`：本回合释放并作用于该编队的部署类战场技能；
  - `equipments?: { id: i32, added_this_round?: bool }[]`：开战时穿戴的装备列表与本回合新穿戴标记（空时省略）。
- **`RecoveredConstruction`**（被 `field_recovery` 回收的地图防御建筑，已不在 `buildings` 中）：
  - `{ team, index, kind, x, z, width, depth, facing, segment_offsets: i64[], skill_id }`（世界坐标、`width`/`depth` 与分段偏移 `segment_offsets` 均为 `cm`）。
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
| `unit_type` | `u32` | 是 | 原生目录 `unit_type_id` |
| `kind` | `string` | 是 | 目录规范 slug（如 `"sandworm"`、`"rhino"`、`"larva"`） |
| `level` | `u32` | 是 | 权威等级（来自 `identities.units[].level`，完整覆盖部署、召唤与衍生单位） |
| `original_team` | `u32` | 是 | 诞生时的原始阵营（来自 `identities.units[].original_team_id`，终身不变） |
| `origin` | `UnitOrigin` | 是 | 直接复用 MCFR `identities.units[].origin`（`deployed` / `summon` / `produced`） |
| `formation` | `u64` | 否 | 仅 `origin.kind == "deployed"` 时存在，指向 `formation_id` |
| `air` | `bool` | 是 | 开局初始是否为空中单位（来自首帧快照 `Domain::Air` 或目录默认域；战斗中受 EMP 升降空由 `UnitSpan.domain` 记录） |
| `radius` | `i64` | 是 | 碰撞半径（`cm`） |
| `max_life` | `i32` | 是 | 全场最大观测生命上限（同帧生灭无快照单位取 `identities.units[].initial_max_life`） |
| `skills` | `SkillSlotMeta[]` | 是 | 按 `slot` 升序排列的权威技能槽位映射表 |
| `spans` | `UnitSpan[]` | 是 | 按 `from` 升序排列且互不重叠的连续存活生命段（常规单位 1 段，复活后多段，同帧生灭单位为空数组 `[]`） |
| `teams` | `TeamSpan[]` | 是 | 存活期间的实时阵营归属分段 `{ from, to, team }`（被策反或反策反时切段） |
| `attack_cycles` | `AttackCycle[]` | 否 | 全部技能槽位的攻击周期列表；空时省略 |
| `skill_states` | `SkillStateSpan[]` | 否 | 非 `idle` 的技能机状态区间；空时省略 |
| `skill_targets` | `SkillTargetSpan[]` | 否 | 各技能槽位非空 `attack_target` 稀疏区间；空时省略 |
| `skill_lock_targets` | `SkillTargetSpan[]` | 否 | 各技能槽位非空 `lock_target` 稀疏区间（供多目标/独立武器与护盾遮挡预瞄使用）；空时省略 |
| `lock_targets` | `TargetSpan[]` | 否 | 机身非空 `mech_lock_target` 稀疏区间；空时省略 |
| `preemptive` | `PreemptiveSpan[]` | 否 | 永久抢占技能（如百夫长近战模式、火獾冲锋）激活与过渡区间；空时省略 |
| `tech_disabled` | `TickSpan[]` | 否 | 单位持有任意 `disable_technology` EMP 增益的连续闭区间 `{ from, to }`；空时省略 |
| `buffs` | `BuffSpan[]` | 否 | 活跃增益区间与逐帧层数；空时省略 |
| `controls` | `ControlSpan[]` | 否 | 黑客策反进度与施控源列表区间；空时省略 |
| `production_lines` | `ProductionLineTrack[]` | 否 | 单位自有常驻产兵时钟轨道；空时省略 |
| `underground` | `Underground` | 否 | 仅目录配置 `underground` 的钻地单位存在；空时省略 |

### `UnitSpan`（单段连续存活轨道）

每条 `UnitSpan` 覆盖闭区间 `[from, to]` 内连续不间断的存活帧（`len = to - from + 1`）：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `from`、`to` | `u32` | 是 | 本存活段首尾逻辑帧（闭区间） |
| `rebirth_count` | `u32` | 是 | 本段内的已完成复活次数（首段 `0`，首次复活后 `1`，依此类推） |
| `x`、`y`、`z` | `Track` | 是 | 世界坐标（`cm`） |
| `vx`、`vz` | `Track` | 是 | 水平速度矢量（`cm/s`，来自 MCFR `velocity`） |
| `body` | `Track` | 是 | 底盘朝向（0.1 度，`0..3600`） |
| `turret` | `Track` | 否 | 炮塔朝向（0.1 度）；无独立炮塔机甲省略 |
| `weapon_rotations` | `WeaponRotationTrack[]` | 否 | 具备原生 `WeaponState.pose` 的独立子武器旋转角轨道 `{ slot, weapon_index, rotation }`；空时省略 |
| `life` | `Track` | 是 | 当前生命值 |
| `max_life` | `Track` | 是 | 当前最大生命值 |
| `personal_shield` | `PersonalShieldTrack` | 否 | `{ energy, max_energy, active, enabled }`；从未启用个人护盾时省略 |
| `motion` | `Track` | 是 | MCFR `MotionState` 标签：`0=idle`, `1=moving`, `2=attacking`, `3=stopped`, `4=transitioning` |
| `move_speed` | `Track` | 是 | 当前有效移速（`cm/s`） |
| `domain` | `Track` | 否 | 逐帧空地域标签：`0=ground`, `1=air`（反映 `FlyTechBehaviour` 受 EMP 升降空）；全段与 `Unit.air` 一致时省略 |
| `visibility` | `Track` | 否 | MCFR `Visibility` 标签：`0=normal`, `1=disappear`, `2=stealth`, `3=hide`；全段恒为 `0` 时省略 |
| `active` | `Track` | 否 | `0`/`1`；全段恒为 `1` 时省略 |
| `targetable` | `Track` | 否 | `0`/`1`；全段恒为 `1` 时省略 |
| `siege_elapsed` | `Track` | 否 | 活跃掘进计时（`ms`，非活跃帧为 `-1`）；全段无掘进时省略 |
| `pose` | `{ clip: Track, time: Track }` | 否 | 可选 `unit_pose` 仪表盘通道基础层采样；无姿态通道时省略 |

### 技能槽位元数据与动作周期（`SkillSlotMeta`、`AttackCycle`、`SkillStateSpan`）

`Unit.skills[]` 严格镜像原生 `SkillManager.GetSkills()` 的槽位排布（主技能及其并入主组的科技槽在前，其余已研发 `extra_weapons` 按 `skill_id` 升序排列，依据 `original_team` 布局科技确定性构造，杜绝硬编码槽位下标）：

```text
SkillSlotMeta = {
  slot           : u16,
  skill_id       : i32,          // 目录原生技能 ID（如 5001 犀牛主攻、5002 旋风斩、23001 沙虫主攻）
  tech_id        : i32 | null,   // 来源科技 ID；主技能省略
  role           : "main" | "extra",
  kind           : "projectile" | "direct" | "suicide" | "support" | "around" | "laser" | "control_beam" | "sweep",
  melee          : bool,
  weapon_mode    : "normal" | "group" | "standalone" | "side_arm",
  fusillade      : bool,         // 仅 true 时写出（齐射型组武器，如雷电/旋涡）
  preemptive     : bool,         // 仅 true 时写出（永久抢占技能，如百夫长 32002、火獾 20002）
  weapon_indices : i32[],        // 该槽位绑定的原生 weapon_index 列表
  timing         : {
    prepare_ms      : u32,       // 目录默认蓄力/预热时长（ms）
    attack_point_ms : u32,       // 目录默认攻击前摇（ms，对应 Skill.GetDefaultAttackPoint）
    backswing_ms    : u32,       // 目录默认攻击后摇（ms，对应 Skill.GetDefaultAttackBackswing）
    cooling_ms      : u32        // 目录默认冷却时长（ms）
  }
}
```

渲染宿主可直接按原生 `GRClient` 规则消费 `SkillSlotMeta`：

- 攻速动画倍率按原生 `AnimationController.GetAttackAniSpeed()` 结合 `timing` 与 `AttackCycle.interval_ticks` 计算，无需手写逐单位挥砍时长表；
- 多武器非投射物槽位（`weapon_indices.length > 1`）：`laser` / `control_beam` 对全部 `weapon_indices` 并发出束（镜像 `ChanneledSkill.OnSkillFirstAttackStart`，如钢球双激光），近战 `direct` 按 `AttackCycle.sequence % weapon_indices.length` 左右交替（镜像 `NormalSkill.OnSkillPerformAttack`，如犀牛双刃）；`group` / `standalone` 多目标技能已由 `FightSkillFactory` 拆为独立槽位并各自持有唯一 `weapon_indices`。

`AttackCycle` 直接由 MCFR `skills[].enabled` 的状态机边沿与事件流提取，不依赖单位类型硬编码：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `slot` | `u16` | 是 | 对应 `Unit.skills[slot]`，渲染层据此唯一获取 `skill_id`/`tech_id`/`role`/`kind`/`timing` |
| `sequence` | `u32` | 是 | 该槽位全场单调递增攻击序号（`0, 1, 2, ...`，对应 `SkillAttackController.totalAttackCount`，不因切换目标或重入 `Attack` 态归零） |
| `start_tick` | `u32` | 是 | 本次攻击起手帧（进入 `Attack` 且 `attack_count` 递增或重入的逻辑帧） |
| `impact_tick` | `u32` | 否 | 离开前摇进入攻击结算的逻辑帧（`AttackPhase::Attacking` 首帧、瞬发进入 `After` 帧或首次释弹/直接命中）；前摇被打断时省略 |
| `attacking_end_tick` | `u32` | 否 | 多帧持续 `AttackPhase::Attacking`（如深渊扫射、连射弹幕）的末帧（`attacking_end_tick > impact_tick`）；单帧瞬发命中时省略 |
| `end_tick` | `u32` | 是 | 后摇完成或被打断退出的末帧（闭区间 `start_tick <= end_tick`） |
| `interval_ticks` | `u32` | 是 | 起手帧的 MCFR `current_attack_interval`（供渲染层按实际攻速动态缩放动画速率） |
| `attack_index` | `u32` | 是 | 起手帧的 MCFR `attack_count`（`>= 0`，对应当前锁定目标内的连续入攻计数，供激光递增阶数使用；跨目标单调计数见 `sequence`） |
| `target` | `ObjectRef` | 否 | 起手帧的 MCFR `attack_target`（供渲染层在起手瞬间读取目标距离与空地域，如沙虫近/远/空/地混合树） |
| `cancelled` | `bool` | 否 | 仅在本周期未完成 `perform_count` 递增即被打断（阵亡、EMP 禁用或离开 `Attack` 态）时写出 `true`；正常完成时省略 |
| `sweep` | `SweepStroke` | 否 | 仅 `kind == "sweep"` 的周期存在：由引擎在进入 `Attacking` 首帧按原生 `FightSweepSkill.CreateAttackArea` + 当帧 EMP 状态投影的运行时扫射几何 `{ start: [x, z], end: [x, z], width, duration_ticks, targets_air?, crosses_shields? }`（坐标与宽度为 `cm`）；渲染层只需在 `[start, end]` 间插值并按活体护盾做圆壳截停（镜像 `SweepLaser.Set`） |

`SkillStateSpan` 记录全部非 `idle` 的技能槽状态（`status` 取值：`"disabled"`、`"prepare"`、`"attack"`、`"cooling"`、`"reloading"`、`"lock"`），采用闭区间 `{ slot, status, from, to }`，完整保留蓄力、装弹、过热、抢占锁定与 EMP 禁用区间。

`PreemptiveSpan = { slot: u16, skill_id: i32, from: u32, to: u32, ready_tick?: u32 }` 记录永久抢占技能（`SkillSlotMeta.preemptive == true`）从主技能进入 `Lock`（`from`）直至该存活段结束（`to`）的活跃区间；其中 `[from, ready_tick)` 为真实变身/换装过渡窗（如百夫长丢枪掏盾的 1.5 秒过渡，`ready_tick == from` 表示零延迟即时切换，过渡未完成即阵亡或终局时省略 `ready_tick`）。

### 增益、策反与产兵子结构

- `BuffSpan = { data: BuffDataRef, source?: ObjectRef, source_team: u32, from: u32, to: u32, duration: i32, stacks: Track }`：对连续帧保持同 `(data, source, source_team, occurrence)` 的活跃增益归并，保留逐帧 `stacks`（如叠加狂暴层数）。
- `TickSpan = { from: u32, to: u32 }`：用于 `Unit.tech_disabled`，标记单位受任意 `disable_technology` EMP 增益影响的连续闭区间。
- `ControlSpan = { from: u32, to: u32, progress: Track, sources: ObjectRef[] }`：按连续同 `sources` 集合分段，保留逐帧策反进度 `progress`。严格对齐原生 `TeamTranslationSystem` 与 `LifeBar3D` 契约：
  - 翻边完成条件为 `progress >= life`（当前生命值），实时策反完成度为 `progress / life`；
  - 原生血条叠加紫条（`LifeBar3D.SetSpecialEffectBar`）的填充比例为 `progress / max_life`，紫条追上残血边缘（`life / max_life`）的瞬间即完成翻边；
  - 骇客控制光束本身的显隐由施法者的 `skill_states`（`"attack"`，蓄力盘光由 `"prepare"` 驱动）与 `skill_targets` 驱动，从而原生覆盖对能量护盾、建筑及佩戴控制免疫装备的目标（这类目标不会在 `controls` 中产生条目，但仍会受控制光束的 0.3 倍伤害）。
- `ProductionLineTrack = { source_id: i32, from: u32, to: u32, counter: Track }`：保留单位自有产兵线逐帧计数 `interval_time_counter`。
- `Underground = { transitions: UndergroundTransition[] }`：`UndergroundTransition = { kind: "burrow" | "emerge", from: u32, to: u32, duration: u32 }`，依据 `original_team` 科技加速率与 `motion`/`visibility` 推导钻地与破土过渡窗。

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
  follow_targets : FollowTargetSpan[]  // 非空时省略空数组；{ from, to, unit_id }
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
| `building_type` | `u32` | 是 | 原生 `building_type_id` |
| `category` | `"tower" \| "construction" \| "interceptor"` | 是 | 来自 `identities.buildings[].kind` |
| `kind` | `string` | 是 | 来自 `identities.buildings[].name`（如 `"energy_tower"`、`"anti_armor_turret"`、`"defensive_wall"`、`"interceptor"`） |
| `group` | `i32` | 否 | 来自 `construction_index` 或 `contraption_index`（多节城墙共享同一 `group`） |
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

身份与哨兵导弹归属直读 `identities.json.missiles` 与 `ProjectileReleased` 事件：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id` | `u64` | 是 | MCFR `projectile_id` |
| `team` | `u32` | 是 | 投射物所属阵营 |
| `owner` | `ObjectRef` | 否 | 发射者引用（无主哨兵导弹省略） |
| `target` | `ObjectRef` | 否 | 目标引用 |
| `skill_slot` | `u16` | 否 | 发射技能槽位（来自 `ProjectileReleased`） |
| `weapon_index` | `i32` | 否 | 发射武器下标（来自 `ProjectileReleased`） |
| `kind` | `string` | 否 | 仅当 `id` 位于 `identities.missiles` 时为 `"missile"` |
| `contraption_index` | `i32` | 否 | 哨兵导弹来源装置索引（来自 `identities.missiles`） |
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
| `id`、`team` | `u64` / `u32` | 是 | MCFR `shield_id` 与原生只读阵营 |
| `source` | `ShieldSourceKind` | 是 | `"contraption"` / `"commander_skill"` / `"owner_advanced"` / `"spawned_temporary"` |
| `origin` | `ShieldOrigin` | 是 | 直接复用 `identities.shields[].source` |
| `owner` | `ObjectRef` | 否 | 仅携带盾非空 |
| `round_policy` | `ShieldRoundPolicy` | 是 | 回合结束策略 |
| `from`、`to` | `u32` | 是 | 快照闭区间 |
| `x`、`z`、`radius`、`energy`、`max_energy`、`active` | `Track` | 是 | 球心（`cm`）、半径（`cm`）、能量与活跃态（`0`/`1`） |
| `enabled` | `Track` | 否 | 仅携带盾控制器存在（`0`/`1`，反映 EMP 禁用） |
| `recover_due_tick` | `Track` | 否 | 再生屏障恢复目标帧（无冷却或恒为 `null` 时省略，非空轨道中 `0` 表示当前无恢复帧） |

### `Terrain`

- `Terrain = { id: u64, team?: u32, origin: TerrainOrigin, remaining_rounds?: u32, lifetime_ticks?: i32, frames: TerrainFrame[] }`：
  - `origin` 直接复用 `identities.terrains[].origin`；
  - `frames[]` 为形态不变帧合并后的闭区间 `{ from, to, kind, x, z, radius, grid }`，网格位图已解除 MCFR 转置为世界坐标行序（`rows[z]` 的第 `x` 位代表格子 `(x, z)`）。

### `Deployment`

- `Deployment = { skill_id?: u64, skill_type_id?: u32, team: u32, ordinal: usize, kind: string, geometry: "line" | "circle" | "path", x0: i64, z0: i64, x1: i64, z1: i64, radius: i64, start_ms: i64, interval_ms: i64, count: u32, path?: [i64, i64][], trigger_tick?: u32 }`：
  - `skill_id`、`skill_type_id` 与 `trigger_tick` 直读自 `identities.json.skills[]`；
  - 所有战场技能（含随机打击 `orbital_bombardment` / `lightning_storm` 与线式打击 `ion_blast`）的实际落地与护盾截停均由 `events` 中的 `battle_skill_resolved` 权威驱动。

---

## 实时编队经验与战损统计

### `FormationTrack`（`formations`）

对齐 `identities.json.formations`、`formations.parquet` 与 `meta.json.settlement.formations`，供任意帧展示编队实时升级进度条与战后经验终值：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `formation_id` | `u64` | 是 | 原生编队 ID（`1..=D`） |
| `team` | `u32` | 是 | 所属原始阵营 |
| `placement_index` | `i32` | 是 | `layout.json` 对应阵营 `units[].index` |
| `unit_type` | `u32` | 是 | 目录 `unit_type_id` |
| `kind` | `string` | 是 | 目录单位 slug |
| `level` | `u32` | 是 | 开局编队等级 |
| `members` | `u64[]` | 是 | 按槽位序排列的 `unit_id` 列表 |
| `from`、`to` | `u32` | 是 | 快照闭区间 |
| `experience` | `Track` | 是 | 逐帧累计经验（0.01 经验；MCFR `-1.0` 哨兵规范化为 `0`） |
| `max_experience` | `i64` | 是 | 满槽经验上限（0.01 经验，恒为正整数） |
| `settled_experience` | `i64` | 是 | `meta.json.settlement` 经 `PruneExp` 截断后的战后累计整数经验（哨兵 `-2^32` 记为 `0`） |

### `StatisticTrack`（`statistics`）

对齐 `statistics.parquet`，按 `(team, recorder, recorder_id)` 组织，供任意帧渲染实时伤害、实伤、击杀与承伤排行榜：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `team` | `u32` | 是 | 统计归属阵营 |
| `recorder` | `RecorderKind` | 是 | `"formation"` / `"construction"` / `"unit"` |
| `recorder_id` | `u64` | 是 | `formation_id` / 建筑组合 `recorder_id` / 独立 `unit_id` |
| `from`、`to` | `u32` | 是 | 统计行出现闭区间（部署编队与建筑自 `1` 起，无编队单位自首次触发统计起） |
| `damage` | `Track` | 是 | 累计减伤后伤害（`DamageMax`） |
| `damage_real` | `Track` | 是 | 累计实扣生命与个人护盾能量（`DamageReal`） |
| `kills` | `Track` | 是 | 累计击杀数（`KillCount`） |
| `damage_taken` | `Track` | 是 | 累计承受伤害（`DamageTaken`） |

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
| `unit_created` | `x, y, z: i64`, `team: u32`, `unit_type: u32` | 战斗帧内新单位创建 |
| `unit_died` | `x, y, z: i64`, `reason: UnitDeathReason` | 保留 `combat` / `suicide` / `dominion_core` |
| `building_destroyed` | `x, y, z: i64`, `reason: BuildingDestroyedReason` | 保留 `combat` / `team_defeated` |
| `unit_team_changed` | `previous_team: u32`, `new_team: u32` | 策反或反策反阵营切换 |
| `shield_created` | `x, y, z: i64`, `team: u32`, `source_kind: ShieldSourceKind` | 战场护盾创建 |
| `shield_destroyed` | `x, y, z: i64`, `reason: ShieldDestroyedReason` | 保留耗尽/宿主阵亡等原因 |
| `terrain_created` | `x, y, z: i64`, `radius: i64`, `team?: u32`, `terrain_type: TerrainType` | 动态地形创建 |
| `terrain_removed` | `x, y, z: i64`, `reason: TerrainRemovedReason` | 动态地形移除 |
| `buff_applied` | `buff_id: u32`, `duration: i32` | 增益新施加或刷新 |
| `buff_removed` | `buff_id: u32`, `reason: BuffRemovedReason` | 增益移除 |
| `battle_skill_resolved` | `skill_id: u64`, `team: u32`, `layout_ordinal: u32`, `sub_index: u32`, `x, y, z: i64`, `radius: i64`, `interrupted_by?: ObjectRef` | 战场技能子效果落地或护盾截停结算 |

---

## 规范形式

两份从同一 MCFR 录制（与相同对局上下文）构建的 `Timeline` 必须产出字节等价的序列化结果，各集合按以下规范序排列：

| 集合 | 规范顺序 |
| --- | --- |
| `units` | 按 `id` 严格升序 |
| `Unit.skills` | 按 `slot` 严格升序 |
| `Unit.spans`、`Unit.teams`、`Unit.lock_targets`、`Unit.controls`、`Unit.tech_disabled` | 按 `from` 严格升序 |
| `Unit.attack_cycles` | 按 `(start_tick, slot, sequence)` 升序 |
| `Unit.skill_states`、`Unit.skill_targets`、`Unit.skill_lock_targets` | 按 `(slot, from)` 严格升序 |
| `Unit.preemptive` | 按 `(from, slot)` 严格升序 |
| `Unit.buffs` | 按 `(from, data.kind, data.id, source_team, source)` 升序 |
| `Unit.production_lines` | 按 `(source_id, from)` 严格升序 |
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
| `opening.formations` | 按 `(team, placement_index)` 严格升序；内层 `applied_skills` 按 `(kind, skill_id)` 升序 |
| `opening.recovered_constructions` | 按 `(team, index)` 严格升序 |
| `opening.new_contraptions` | 按 `(team, index)` 严格升序 |
| `opening.sides[].unlocked_units` | 按字典序严格升序去重 |

---

## 排除字段

以下字段被有意排除出 `Timeline` 格式契约，分别交由上游目录或下游渲染宿主承担：

1. **视觉与美术资产参数**：单位 2D/3D 局部枪口/喷口偏移坐标（`barrels`）、枪管交替规则、视觉弹道抛物线曲线、骨骼关键帧、动画 Clip 时长与混合树阈值（如 `attackMaxDistance`）、粒子颜色、纹理、头像、技能图标、效果文案（如 `officers.json`），以及 `S(0)` 首帧操作标注的视觉样式、颜色编码与战前动画编排——均归属渲染宿主应用（如 `mechbench`），通过 `(unit_type, skill_id, weapon_index)` 与静态目录关联，避免引擎层耦合模型资产或前端表现变化。
2. **完整 Q32.32 原始精度与内容哈希**：`Timeline` 服务于回放渲染与交互检视，采用厘米/0.1 度整数与差分游程编码；精确位级比对与防篡改校验始终由 MCFR 原始容器承担（见 [`mcfr.md`](../mcfr/mcfr.md)）。
3. **MCFR 内部碰撞与调度细节**：`ProjectileState.spawn_containing_shields`、`ProjectileState.cached_target_radius`、`ShieldState.active_order`、`ShieldControllerState.energy_record`、`TerrainState.applications` 逐体周期时钟、`BuffState.elapsed`/`step`、静态配置属性（攻距/射速表/碰撞开关）——后者统一从 `catalog::export_json()` 读取，避免在每份回放时间轴中冗余重复。
4. **原生游戏路径航点队列（`mobile_beacon` 运行态）**：MCFR 不记录 `PilotAI` 的实时航点完成状态；`Timeline` 仅在 `deployments` 中输出规范三点路径几何，是否估算路径指示器淡出时机由渲染宿主自行决定。
5. **非 `unit_pose` 的研究诊断仪表盘通道**：`rvo_*`、`target_search`、`target_candidate`、`skill_attackable_checker`、`projectile_reach`、`exp_range` 属研究调试数据，通过 `mechcore query` 直接在 MCFR 上查询，不进入回放 `Timeline`。

---

## 待决问题

1. **二进制零拷贝 IPC 编码**：当前以 JSON 作为唯一传输契约；若后续渲染宿主（如 `mechbench`）在满编后期回合或高频试验场重算中实测单回合 IPC 与解析耗时超过交互预算（例如 >100 ms），优先在 `mechcore-engine` 中补充类似 glTF（`.glb`）的混合二进制封装——保留语义元数据为 JSON 头、将高占比的数值 `Track` 打包为连续 `TypedArray` 二进制池并通过 Tauri v2 `ipc::Response` 传输，而非引入 Arrow 或 MessagePack。
2. **自定义皮肤/挂点扩展键**：当前挂点查表键为 `(unit_type, skill_id, weapon_index)`；若未来渲染宿主支持单位皮肤切换，皮肤标识由宿主会话配置单独持有，还是在对局回放元数据中透传。
