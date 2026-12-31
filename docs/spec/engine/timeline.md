# Mechcore 时间轴格式规范（Timeline）

## 范围

本契约定义 `mechcore-engine`（`crates/engine/src/timeline`）输出的回放时间轴文档 **`Timeline`**（`schema: "mechcore.timeline"`，`schema_version: 3`）的权威 JSON 结构、单位量化规则、流式注解帧投影语义与规范形式。

`Timeline` v3 严格定位为**单回合布局 `Layout` 自开战首帧 `S(0)` 起的纯函数投影**：

- 录制级元数据、场地边界、部署区、双边结算扣血与幸存者归因（`field`、`regions`、`cores`、`score_sources`）；
- 以对象为中心转置后的逐帧轨道与稀疏区间：`units`（含多段存活生命、阵营切换、权威技能槽位元数据、攻击动作周期、技能状态机、独立武器转角、增益、策反进度、产兵时钟、通用运动过渡窗与声明式行为状态机区间）、`rebirths`、`buildings`、`projectiles`、`shields`、`terrains`；
- 战场技能部署几何与实例/触发帧关联（`deployments`）；
- 实时编队经验轨道（`formations`）与实时战损/击杀统计轨道（`statistics`）；
- 与 `TransitionEvents` 15 种离散迁移事件无损对齐的统一事件流（`events`）。

战前部署态差分、商店补给、军官/卡组/科技报价与跨回合增援日志归属对局层（`state` / `match`）与前端宿主自行维护，不再混入单回合 `Timeline`。

与兄弟契约的分工：

- [`stream.md`](../mcfr/stream.md)：定义 `mechcore-frame` 的两层流式契约——核心规范帧 `TickFrame`（`FrameSink`）与可演进单帧执行注解 `TickAnnotations`（`AnnotatedFrameSink`）；`TimelineBuilder` 仅实现 `AnnotatedFrameSink`，直接消费来自实时模拟器的 `AnnotatedTick<'_>`，不从离线 `.mcfr` 录制逆推表现细节；
- [`mcfr.md`](../mcfr/mcfr.md)：定义 `WorldSnapshot`、`TransitionEvents`、`Identities` 与 `Settlement` 的持久化格式与内容哈希；
- [`pack.md`](../modpack/pack.md)：定义运行时 `ModPack` 规则包及其前端视觉与本地化资产清单（`assets/manifest.yaml`、`assets/i18n/<locale>.yaml`）；
- [`engine.md`](engine.md)：定义生成 `Timeline` 的 Rust 门面入口（`prepare_session`、`compute_round`、`compute_round_cancellable`、`timeline_from_layout` 与 `TimelineView`）与错误分类；
- [`rpc.md`](../mechcore/rpc.md)：定义无状态 `timeline` RPC 方法（同时接受 `context.layout` 与 `context.state + actions`，后者在 RPC 边界投影为战斗 `Layout` 后进入同一纯 `S(0)` 时间轴管线）。

### 引擎层与渲染宿主层的职责分层

本规范在 `mechcore`（规则与逻辑层）与上层渲染宿主之间划定明确边界：

- **`mechcore`（本规范覆盖）**：输出自 `S(0)` 起与实时模拟完全同源的纯逻辑事实与统一 **ModPack 语义键**——实体权威 ID、语义键（`kind` / `skill_key` / `tech_key` / `key` / `machine`）、逻辑坐标/速度/朝向、由技能状态机与 `TickAnnotations` 直接投影的攻击周期（`AttackCycle`，含权威 `SweepStroke`）、非攻击态区间（`SkillStateSpan`）、永久抢占窗口（`PreemptiveSpan`）、通用运动过渡窗（`Locomotion`）、多态声明式行为区间（`CustomStateSpan`）、独立武器逻辑旋转角（`WeaponRotationTrack`）、实时经验与战损统计以及 15 种完整事件（含权威死亡爆炸半径）。**`Timeline` 不携带任何战前部署差分、商店经济、展示名称、效果说明文案、图标键或视觉样式参数**；
- **渲染宿主层（消费 [`pack.md#视觉与本地化资产清单assets`](../modpack/pack.md#视觉与本地化资产清单assets)）**：以 `(unit_key, skill_key, active_tech_keys)` 等语义键为唯一查表键，从合并后的 `ModPack` 资产清单与本地化文件解析 3D 模型、枪口/喷口挂点、骨骼动画、VFX 预设/覆盖与多语言文本，并由宿主自身管理跨回合对局元数据（开局核血、补给、军官、部署动作日志等）。

---

## 公共编码与量化约定

### 坐标系与数值量化

所有空间与角度值均从 Q32.32 定点数按最近整数四舍五入量化为有符号 64 位整数（`scaled(raw, scale) = (raw * scale + 2^31) >> 32`）：

| 物理量 | 单位 | 换算关系 | 说明 |
| --- | --- | --- | --- |
| 坐标、长度、半径、尺寸 | 厘米（`cm`） | `raw_q32 * 100` | 左手 Y 轴朝上世界坐标系：`+x` 向右、`+z` 向北、`+y` 向上 |
| 速度 | 厘米/秒（`cm/s`） | `raw_q32 * 100` | 对应 `velocity`、`move_speed` |
| 朝向与旋转角 | 0.1 度（`0..3600`） | `(raw_q32 * 10).rem_euclid(3600)` | `0` 指向 `+z`，顺时针 `900` 指向 `+x` |
| 经验（实时轨道） | 0.01 经验（`centi-exp`） | `max(0, raw_q32) * 100` | 负值哨兵 `-1.0` 规范化为 `0` |
| 时间（部署配置） | 毫秒（`ms`） | `raw_q32 * 1000` | 用于 `Deployment` 的延迟与间隔 |
| 逻辑帧 | `u32` | `0..=ticks` | `0` 为入战初始帧 `S(0)`，`1..=ticks` 为战斗推进帧；帧率由 `ticks_per_second` 给出（固定 `20`） |

### 区间端点约定

- **采样闭区间 `[from, to]`**：所有直接对应逐帧状态表的对象与区间（`UnitSpan`、`TeamSpan`、`TargetSpan`、`SkillTargetSpan`、`SkillStateSpan`、`PreemptiveSpan`、`BuffSpan`、`ControlSpan`、`ProductionLineTrack`、`CustomStateSpan`、`RebirthSpan`、`FollowTargetSpan`、`Building`、`Projectile`、`Shield`、`TerrainFrame`、`FormationTrack`、`StatisticTrack`）一律采用**双端闭区间** `from <= to`，覆盖逻辑帧 `from..=to`，轨道长度为 `to - from + 1`。
- **攻击周期 `[start_tick, end_tick]`**：`AttackCycle` 采用双端闭区间 `start_tick <= end_tick`（瞬发单帧攻击满足 `start_tick == impact_tick == end_tick`）。
- **运动过渡区间 `[from, to)`**：`LocomotionTransition` 采用左闭右开区间 `from < to`，观测帧数为 `to - from`，完整过渡时长由 `duration`（逻辑帧数）给出。

### 统一实体引用（`ObjectRef`）

全文档统一复用 `mechcore-frame` 的结构体引用编码：

```json
{ "kind": "unit", "id": 12 }
```

`kind` 取值与 `ObjectKind` 完全一致：`"unit"`、`"projectile"`、`"building"`、`"shield"`、`"terrain"`、`"battle_skill"`；`id` 为对应命名空间从 `1` 起的正整数。

### 差分游程轨道（`Track`）

高频逐帧整数序列编码为 JSON 混合数组 `Track`：

- 整数元素 `d` 表示相对上一帧的差分值（首元素为绝对初值）；
- 字符串元素 `"k"`（`k >= 3`）表示连续保持当前值不变 `k` 帧；
- 消费端从 `acc = 0` 顺序累加整数、遇到字符串 `"k"` 时重复输出 `acc` 共 `k` 次，即可无损还原完整长度的 `i64` 序列。

### 流式投影契约（`AnnotatedFrameSink`）

`TimelineBuilder` 实现 [`stream.md`](../mcfr/stream.md) 的 `AnnotatedFrameSink` 接口：

- `on_start` 记录规则包兼容构建号、生产者与布局上下文；
- `on_tick(AnnotatedTick { frame, annotations })` 在单遍内同时消费权威规范帧 `TickFrame` 与当帧已确定的 6 类 `TickAnnotations`（`unit_skills`、`locomotion`、`behavior_states`、`sweeps`、`death_detonations`、`preemptions`），零静态 AST 逆推与零影子状态机；
- 若上游支持实时沙盘或边算边播，可通过 `on_identity_delta` 提前解析新增实体语义键；
- `on_finish(identities, settlement)` 一次性补齐所有实体身份归属（建筑类别/语义键、编队与结算经验、部署技能实例关联、双边结算扣血与终帧幸存者归因）并冻结输出 `Timeline`。

---

## 顶层结构（`Timeline`）

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `schema` | `string` | 是 | 固定 `"mechcore.timeline"` |
| `schema_version` | `u32` | 是 | 时间轴格式版本，当前固定为 `3`（纯 `S(0)` 布局注解直投版本） |
| `game_build` | `string` | 是 | 对应的规则包兼容构建标识（对齐当前加载 `ModPack` 的 `compat_build`） |
| `producer` | `"simulator"` | 是 | 帧流生产者 |
| `round` | `i32` | 是 | 战斗回合号 |
| `ticks` | `u32` | 是 | 终止逻辑帧号（`>= 1`，状态轨道覆盖 `S(0)..S(ticks)`，事件覆盖 `E(1)..E(ticks)`） |
| `ticks_per_second` | `u32` | 是 | 每秒逻辑帧数（固定 `20`） |
| `cores` | `[Core, Core]` | 是 | 蓝方（下标 `0`）与红方（下标 `1`）本回合核心结算伤害 |
| `score_sources` | `ScoreSource[]` | 是 | 终帧幸存单位对核心扣血的逐体归因（空数组表示无归因或归因降级） |
| `field` | `{ half_width: i64, half_depth: i64 }` | 是 | 包覆六个部署区与全场实体外加 25 米边距的画布半宽与半深（`cm`） |
| `regions` | `DeploymentRegion[]` | 是 | 双方主区与两侧翼共 6 个部署矩形区域，每项为 `{ team: u32, flank: bool, x0: i64, z0: i64, x1: i64, z1: i64 }`（世界坐标 `cm`） |
| `units` | `Unit[]` | 是 | 全部战斗单位（含开局部署、召唤、衍生及同帧生灭单位） |
| `rebirths` | `Rebirth[]` | 是 | 处于复活等待任务中的单位轨迹（无复活时为空数组） |
| `buildings` | `Building[]` | 是 | 双方双塔、防御建筑与拦截器装置 |
| `projectiles` | `Projectile[]` | 是 | 飞行投射物轨道 |
| `shields` | `Shield[]` | 是 | 全部战场球形护盾 |
| `terrains` | `Terrain[]` | 是 | 全部动态战场地形 |
| `deployments` | `Deployment[]` | 是 | 本回合释放的指挥官战斗类战场技能部署几何与实例/触发帧关联 |
| `formations` | `FormationTrack[]` | 是 | 全部开局部署编队的逐帧经验与战后结算经验 |
| `statistics` | `StatisticTrack[]` | 是 | 逐帧累计战损、实伤、击杀与承伤统计 |
| `events` | `TimelineEvent[]` | 是 | 与 `TransitionEvents` 1:1 对应的完整 15 类离散迁移事件流 |

### `Core` 与 `ScoreSource`

- `Core = { seat: "blue" | "red", damage: i32 }`：`damage` 取自 `settlement.teams[1 - team].score`。战前核血、核心血量上限、剩余补给、军官清单与能量塔卡面均属于对局级上下文，由持有 `state` / `match` 的宿主自行维护。
- `ScoreSource = { unit: u64, team: u32, score: i64, x: i64, y: i64, z: i64 }`：按终帧存活单位归因的得分与终帧位置（`cm`），双边合计校验等于 `settlement.teams[team].score`。

---

## 单位与复活实体

### `Unit`

每个出现在 `identities.units` 中的单位对应一条 `Unit` 记录：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id` | `u64` | 是 | 规范化后的 `unit_id` |
| `kind` | `string` | 是 | `ModPack` 单位语义键（如 `"brawler"`、`"sniper"`、`"tank"`） |
| `level` | `u32` | 是 | 权威等级（来自 `identities.units[].level`，完整覆盖部署、召唤与衍生单位） |
| `original_team` | `u32` | 是 | 诞生时的原始阵营（终身不变） |
| `origin` | `UnitOrigin` | 是 | 直接复用 `identities.units[].origin`（`deployed` / `summon` / `produced`） |
| `formation` | `u64` | 否 | 仅 `origin.kind == "deployed"` 时存在，指向 `formation_id` |
| `air` | `bool` | 是 | 开局初始是否为空中单位（战斗中受域切换影响由 `UnitSpan.domain` 记录） |
| `radius` | `i64` | 是 | 碰撞半径（`cm`） |
| `max_life` | `i32` | 是 | 全场最大观测生命上限（同帧生灭无快照单位取 `identities.units[].initial_max_life`） |
| `skills` | `SkillSlotMeta[]` | 是 | 按 `slot` 升序排列的权威技能槽位语义映射表（直投自 `TickAnnotations.unit_skills` + 由扁平 `main_weapon` / `technologies.<id>.weapon` 或显式 `skill_slots` 编译展开后的静态 `UnitSpec.skill_slots`） |
| `spans` | `UnitSpan[]` | 是 | 按 `from` 升序排列且互不重叠的连续存活生命段（常规单位 1 段，复活后多段，同帧生灭单位为空数组 `[]`） |
| `teams` | `TeamSpan[]` | 是 | 存活期间的实时阵营归属分段 `{ from, to, team }`（被策反或反策反时切段） |
| `attack_cycles` | `AttackCycle[]` | 否 | 全部技能槽位的攻击周期列表；空时省略 |
| `skill_states` | `SkillStateSpan[]` | 否 | 非 `idle` 的技能机状态区间；空时省略 |
| `skill_targets` | `SkillTargetSpan[]` | 否 | 各技能槽位非空 `attack_target` 稀疏区间；空时省略 |
| `skill_lock_targets` | `SkillTargetSpan[]` | 否 | 各技能槽位非空 `lock_target` 稀疏区间；空时省略 |
| `lock_targets` | `TargetSpan[]` | 否 | 机身非空 `mech_lock_target` 稀疏区间；空时省略 |
| `preemptive` | `PreemptiveSpan[]` | 否 | 永久抢占技能激活与过渡区间（直投自 `TickAnnotations.preemptions`）；空时省略 |
| `tech_disabled` | `TickSpan[]` | 否 | 单位持有任意禁用科技类增益的连续闭区间 `{ from, to }`；空时省略 |
| `buffs` | `BuffSpan[]` | 否 | 活跃增益区间与逐帧层数；空时省略 |
| `controls` | `ControlSpan[]` | 否 | 阵营策反进度与施控源列表区间；空时省略 |
| `production_lines` | `ProductionLineTrack[]` | 否 | 单位自有常驻产兵时钟轨道；空时省略 |
| `locomotion` | `Locomotion` | 否 | 仅目录配置 `UnitSpec.locomotion` 或发生运动过渡的单位存在，直投自 `TickAnnotations.locomotion`（无过渡时写出 `{"transitions": []}`）；无特殊运动能力时省略 |
| `custom_states` | `CustomStateSpan[]` | 否 | 所有多态声明式行为状态机（`states.len() > 1`，包括围攻姿态 `siege_mode`、空地切换 `domain_transition`、近战切换 `melee_mode` 等）的权威驻留区间 `{ machine, state, from, to, duration? }`，直投自 `TickAnnotations.behavior_states`；空时省略 |

### `UnitSpan`（单段连续存活轨道）

每条 `UnitSpan` 覆盖闭区间 `[from, to]` 内连续不间断的存活帧（`len = to - from + 1`）：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `from`、`to` | `u32` | 是 | 本存活段首尾逻辑帧（闭区间） |
| `rebirth_count` | `u32` | 是 | 本段内的已完成复活次数（首段 `0`，首次复活后 `1`，依此类推） |
| `x`、`y`、`z` | `Track` | 是 | 世界坐标（`cm`） |
| `vx`、`vz` | `Track` | 是 | 水平速度矢量（`cm/s`） |
| `body` | `Track` | 是 | 底盘朝向（0.1 度，`0..3600`） |
| `turret` | `Track` | 否 | 炮塔朝向（0.1 度）；无独立炮塔单位省略 |
| `weapon_rotations` | `WeaponRotationTrack[]` | 否 | 具备独立姿态的子武器旋转角轨道 `{ slot, weapon_index, rotation }`；空时省略 |
| `life` | `Track` | 是 | 当前生命值 |
| `max_life` | `Track` | 是 | 当前最大生命值 |
| `personal_shield` | `PersonalShieldTrack` | 否 | `{ energy, max_energy, active, enabled }`；从未启用个人护盾时省略 |
| `motion` | `Track` | 是 | `MotionState` 标签：`0=idle`, `1=moving`, `2=attacking`, `3=stopped`, `4=transitioning` |
| `move_speed` | `Track` | 是 | 当前有效移速（`cm/s`） |
| `domain` | `Track` | 否 | 逐帧空地域标签：`0=ground`, `1=air`；全段与 `Unit.air` 一致时省略 |
| `visibility` | `Track` | 否 | `Visibility` 标签：`0=normal`, `1=disappear`, `2=stealth`, `3=hide`；全段恒为 `0` 时省略 |
| `active` | `Track` | 否 | `0`/`1`；全段恒为 `1` 时省略 |
| `targetable` | `Track` | 否 | `0`/`1`；全段恒为 `1` 时省略 |

### 技能槽位元数据与动作周期（`SkillSlotMeta`、`AttackCycle`、`SkillStateSpan`）

`Unit.skills[]` 由模拟器的 `UnitSkillBinding` 权威槽位列表叠加编译展开后的目录静态 `UnitSpec.skill_slots`（来源于单位 `main_weapon`、`technologies.<id>.weapon` 及可选显式 `skill_slots`）构成：

```text
SkillSlotMeta = {
  slot           : u16,
  slot_id        : string,       // 宿主 skill_slots 中的槽位键（"main" 或声明槽位键）
  subslot_index  : u16,          // 同槽位展开后的 0-based 子槽序号
  skill_key      : string,       // 派生语义键（"main" / tech_key / slot_id）
  tech_key?      : string,       // 来源科技语义键；主槽与常驻槽省略
  role           : "main" | "extra",
  delivery_kind  : "projectile" | "instant" | "laser" | "control_beam" | "sweep" | "gate_production",
  scheduling     : "primary" | "independent" | "join_group" | "transient_preemptive" | "fsm_controlled",
  self_destruct? : bool,         // 仅 true 时写出
  melee          : bool,
  weapon_layout  : "single" | "group" | "standalone",
  fusillade?     : bool,         // 仅 true 时写出（齐射型组武器）
  emp_immune?    : bool,         // 仅 true 时写出（免疫电磁禁用）
  weapon_indices : i32[],        // 该子槽绑定的武器挂点下标列表
  timing         : {
    prepare_ms      : u32,       // 目录默认蓄力/预热时长（ms）
    attack_point_ms : u32,       // 目录默认攻击前摇（ms）
    backswing_ms    : u32,       // 目录默认攻击后摇（ms）
    cooling_ms      : u32        // 目录默认冷却时长（ms）
  }
}
```

`AttackCycle` 直接由 `EnabledSkill` 状态机边沿、事件流与 `SweepAnnotation` 组合而成：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `slot` | `u16` | 是 | 对应 `Unit.skills[slot]` |
| `sequence` | `u32` | 是 | 该槽位全场单调递增攻击序号（`0, 1, 2, ...`） |
| `start_tick` | `u32` | 是 | 本次攻击起手帧 |
| `impact_tick` | `u32` | 否 | 离开前摇进入攻击结算的逻辑帧；前摇被打断时省略 |
| `attacking_end_tick` | `u32` | 否 | 多帧持续 `AttackPhase::Attacking` 的末帧（`attacking_end_tick > impact_tick`）；单帧瞬发命中时省略 |
| `end_tick` | `u32` | 是 | 后摇完成或被打断退出的末帧（闭区间 `start_tick <= end_tick`） |
| `interval_ticks` | `u32` | 是 | 起手帧的 `current_attack_interval` |
| `attack_index` | `u32` | 是 | 起手帧的 `attack_count`（`>= 0`） |
| `target` | `ObjectRef` | 否 | 起手帧的 `attack_target` |
| `cancelled` | `bool` | 否 | 仅在本周期未完成攻击释放即被打断时写出 `true`；正常完成时省略 |
| `sweep` | `SweepStroke` | 否 | 仅扫射周期存在，直投自 `TickAnnotations.sweeps`：`{ start: [x, z], end: [x, z], width, duration_ticks, targets_air?, crosses_shields? }`（坐标与宽度为 `cm`） |

`SkillStateSpan` 记录全部非 `idle` 的技能槽状态（`status` 取值：`"disabled"`、`"prepare"`、`"attack"`、`"cooling"`、`"reloading"`、`"lock"`），采用闭区间 `{ slot, status, from, to }`。

`PreemptiveSpan = { slot: u16, skill_key: string, from: u32, to: u32, duration_ticks: u32, ready_tick?: u32 }` 由 `TickAnnotations.preemptions` 权威开启，`from` 为永久抢占生效帧，`duration_ticks` 为当帧求值后的标称过渡帧数（瞬时切换为 `0`），`ready_tick` 为首次观测到该槽位离开 `Lock` 态的帧号（未完成即阵亡或终局时省略）。

### 增益、策反、产兵、运动与声明式行为子结构

- `BuffSpan = { key?: string, data: BuffDataRef, source?: ObjectRef, source_team: u32, from: u32, to: u32, duration: i32, stacks: Track }`：对连续帧保持同 `(data, source, source_team, occurrence)` 的活跃增益归并，保留逐帧 `stacks` 与规则包解析语义键 `key`。
- `TickSpan = { from: u32, to: u32 }`：用于 `Unit.tech_disabled`，标记单位受任意禁用科技增益影响的连续闭区间。
- `ControlSpan = { from: u32, to: u32, progress: Track, sources: ObjectRef[] }`：按连续同 `sources` 集合分段，保留逐帧策反进度 `progress`。
- `ProductionLineTrack = { source_key: string, from: u32, to: u32, counter: Track }`：保留单位自有产兵线逐帧计数 `interval_time_counter`，`source_key` 统一解析科技、装备与 `Always` 常驻 `gate_production` 技能槽语义键。
- `Locomotion = { transitions: LocomotionTransition[] }`：`LocomotionTransition = { kind: "enter" | "exit", from: u32, to: u32, duration: u32 }`，由 `TickAnnotations.locomotion`（`Started` / `DurationUpdated` / `Ended`）直接闭合得到，天然覆盖钻地与任意自定义运动状态机及实时时长缩放。
- `CustomStateSpan = { machine: string, state: string, from: u32, to: u32, duration?: u32 }`：由 `TickAnnotations.behavior_states` 直接归并得到，覆盖全部多态声明式行为 FSM（如 `siege_mode` 的 `entrenched`/`unpacking`/`mobile`、`domain_transition` 的 `idle`/`pending_base`/`pending_opposite`、`melee_mode` 的 `dormant`/`transitioning`/`active`）；当入态调度了定时器时附带 `duration`（逻辑帧数）供前端插值。

### `Rebirth`（复活等待任务）

按 `unit_id` 归组，每段连续等待任务对应一条 `RebirthSpan`（与对应 `Unit.spans` 的帧区间严格互斥）：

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

身份归属（`category`、`kind`、`group`、`recorder_id`）全部直读 `identities.buildings`：

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id` | `u64` | 是 | `building_id` |
| `team` | `u32` | 是 | 所属阵营 |
| `category` | `"tower" \| "construction" \| "interceptor"` | 是 | 来自 `identities.buildings[].kind` |
| `kind` | `string` | 是 | 来自 `identities.buildings[].name` 的语义键 |
| `group` | `i32` | 否 | 来自 `construction_index` 或 `contraption_index` |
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

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id` | `u64` | 是 | `projectile_id` |
| `team` | `u32` | 是 | 投射物所属阵营 |
| `owner` | `ObjectRef` | 否 | 发射者引用（无主装置导弹省略） |
| `target` | `ObjectRef` | 否 | 目标引用 |
| `skill_slot` | `u16` | 否 | 发射技能槽位（来自 `ProjectileReleased`） |
| `weapon_index` | `i32` | 否 | 发射武器下标（来自 `ProjectileReleased`） |
| `kind` | `string` | 否 | 装置导弹语义键（来自 `identities.missiles`） |
| `contraption_index` | `i32` | 否 | 装置导弹来源索引（来自 `identities.missiles`） |
| `fired_tick` | `u32` | 是 | 发射逻辑帧（来自 `ProjectileReleased`，缺失时退回 `from`） |
| `from`、`to` | `u32` | 是 | 飞行快照闭区间 |
| `move_range` | `i64` | 是 | 固化射程上限（`cm`） |
| `max_life` | `i32` | 是 | 可拦截投射物最大生命（不可拦截为 `0`） |
| `x`、`y`、`z` | `Track` | 是 | 逐帧逻辑质心世界坐标（`cm`） |
| `life` | `Track` | 否 | 可拦截投射物逐帧生命；`max_life == 0` 时省略 |
| `target_x`、`target_y`、`target_z` | `Track` | 是 | 逐帧缓存目标位置（`cm`） |

### `Shield`

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `id`、`team` | `u64` / `u32` | 是 | `shield_id` 与只读阵营 |
| `source` | `ShieldSourceKind` | 是 | `"contraption"` / `"commander_skill"` / `"owner_advanced"` / `"spawned_temporary"` |
| `origin` | `ShieldOrigin` | 是 | 直接复用 `identities.shields[].source` |
| `owner` | `ObjectRef` | 否 | 仅携带盾非空 |
| `round_policy` | `ShieldRoundPolicy` | 是 | 回合结束策略 |
| `from`、`to` | `u32` | 是 | 快照闭区间 |
| `x`、`z`、`radius`、`energy`、`max_energy`、`active` | `Track` | 是 | 球心（`cm`）、半径（`cm`）、能量与活跃态（`0`/`1`） |
| `enabled` | `Track` | 否 | 仅携带盾控制器存在（`0`/`1`） |
| `recover_due_tick` | `Track` | 否 | 再生屏障恢复目标帧（无冷却或恒为 `null` 时省略，非空轨道中 `0` 表示当前无恢复帧） |

### `Terrain`

- `Terrain = { id: u64, team?: u32, origin: TerrainOrigin, remaining_rounds?: u32, lifetime_ticks?: i32, frames: TerrainFrame[] }`：
  - `origin` 直接复用 `identities.terrains[].origin`；
  - `frames[]` 为形态不变帧合并后的闭区间 `{ from, to, kind, x, z, radius, grid }`，网格位图已解除转置为世界坐标行序（`rows[z]` 的第 `x` 位代表格子 `(x, z)`）。

### `Deployment`

- `Deployment = { skill_id?: u64, team: u32, ordinal: usize, key: string, geometry: "line" | "circle" | "path", x0: i64, z0: i64, x1: i64, z1: i64, radius: i64, start_ms: i64, interval_ms: i64, count: u32, path?: [i64, i64][], trigger_tick?: u32 }`：
  - `key` 为战场技能语义键；
  - `skill_id` 与 `trigger_tick` 直读自 `identities.skills[]`；
  - 实际落地与护盾截停均由 `events` 中的 `battle_skill_resolved` 权威驱动。

---

## 实时编队经验与战损统计

### `FormationTrack`（`formations`）

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `formation_id` | `u64` | 是 | 编队实例 ID（`1..=D`） |
| `team` | `u32` | 是 | 所属原始阵营 |
| `placement_index` | `i32` | 是 | `Layout` 对应阵营 `units[].index` |
| `kind` | `string` | 是 | 目录单位语义键 |
| `level` | `u32` | 是 | 开局编队等级 |
| `members` | `u64[]` | 是 | 按槽位序排列的 `unit_id` 列表 |
| `from`、`to` | `u32` | 是 | 快照闭区间 |
| `experience` | `Track` | 是 | 逐帧累计经验（0.01 经验；`-1.0` 哨兵规范化为 `0`） |
| `max_experience` | `i64` | 是 | 满槽经验上限（0.01 经验，恒为正整数） |
| `settled_experience` | `i64` | 是 | 结算截断后的战后累计整数经验（负哨兵记为 `0`） |

### `StatisticTrack`（`statistics`）

| 字段 | 类型 | 必需 | 说明 |
| --- | --- | --- | --- |
| `team` | `u32` | 是 | 统计归属阵营 |
| `recorder` | `RecorderKind` | 是 | `"formation"` / `"construction"` / `"unit"` |
| `recorder_id` | `u64` | 是 | `formation_id` / 建筑组合 `recorder_id` / 独立 `unit_id` |
| `from`、`to` | `u32` | 是 | 统计行出现闭区间 |
| `damage` | `Track` | 是 | 累计减伤后伤害 |
| `damage_real` | `Track` | 是 | 累计实扣生命与个人护盾能量 |
| `kills` | `Track` | 是 | 累计击杀数 |
| `damage_taken` | `Track` | 是 | 累计承受伤害 |

---

## 迁移事件流（`events`）

每条 `TimelineEvent` 严格 1:1 映射自 `TransitionEvents` 的一行，保持原帧内 `(tick, ordinal)` 顺序：

```text
TimelineEvent = {
  tick        : u32,
  ordinal     : u32,
  subject     : ObjectRef | null,      // 缺省省略
  source      : ObjectRef | null,      // 缺省省略
  source_team : u32 | null,            // 缺省省略
  target      : ObjectRef | null,      // 缺省省略
  kind        : string,                // 15 种 EventKind 之一（snake_case）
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
| `unit_died` | `x, y, z: i64`, `reason: UnitDeathReason`, `explosion_radius?: i64` | 保留全部死因枚举标签；执行自爆或亡语爆炸时由 `TickAnnotations.death_detonations` 权威填充含碰撞半径的爆炸半径（`cm`） |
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

两份从同一 `Layout` 与种子流式构建的 `Timeline` 必须产出字节等价的序列化结果，各集合按以下规范序排列：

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
| `Unit.locomotion.transitions` | 按 `from` 严格升序 |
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

---

## 排除字段

以下字段被有意排除出 `Timeline` v3 格式契约，分别交由对局层、规则包目录、资产清单或下游渲染宿主承担：

1. **战前部署差分与对局经济**：`opening`、`rosters`、`arsenals` 以及 `Core.{begin, supply, officers, tower_cards}` 不属于单回合 `S(0)` 战斗时间轴，统一由持有 `state` / `match` 的宿主自行收集维护。
2. **专用运动/形态兼容冗余字段**：`Unit.underground`（统一由 `Unit.locomotion` 表达）、`Unit.fly_transitions` 与 `UnitSpan.siege_elapsed`（统一由 `Unit.custom_states` 携带权威行为状态与 `duration` 表达）、`SkillSlotMeta.skill_slug`（与 `slot_id` 重复）不再保留。
3. **视觉资产与多语言展示文案**：任何展示名称（`name`）、技能/军官效果说明文案、图标键、3D 模型路径与视觉样式均不进入 `Timeline`，统一由 [`ModPack` 资产与本地化清单](../modpack/pack.md#视觉与本地化资产清单assets)与渲染宿主通过语义键关联提供。
4. **完整 Q32.32 原始精度与内容哈希**：`Timeline` 采用厘米/0.1 度整数与差分游程编码；精确位级比对与防篡改校验始终由 MCFR 原始容器承担（见 [`mcfr.md`](../mcfr/mcfr.md)）。
5. **外部诊断探针**：外部录制器采集的内部求解诊断探针存放于独立旁路目录，既不进入 MCFR 容器也不进入回放 `Timeline`。

---

## 待决问题

1. **二进制零拷贝 IPC 编码**：当单回合满编时间轴的 JSON 传输与解析超过交互预算时，是否应新增 JSON 头配连续 `TypedArray` 二进制池的混合封装格式，而非维持纯 JSON 传输？
2. **自定义皮肤/资产叠层选择透传**：多端共享回放会话声明首选皮肤叠层时，皮肤叠层标识应仅保留在宿主会话配置中，还是允许在会话元数据中作为可选视觉提示透传？
