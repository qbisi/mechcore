# 单位技能与槽位规范（`skills`）

## 范围

本契约定义 [`ModPack`](pack.md) 第 9 个必填标准数据分片（`packs/<id>/data/skills.json`）中 `skills` 映射的静态技能资产 Schema（`SkillSpec`），以及单位与防御建筑通过 `skill_slots` 挂载技能时的槽位装配、共享弹药池、命中结算、属性修正、数值量化、调度抢占与录制投影契约。

与本规范族相邻文档的职责边界（实施本契约时同步对齐对应章节）：

- [`pack.md`](pack.md)：定义 `ModPack` 容器、9 分片布局（`data/skills.json` 纳入完整基础包必填分片，并与单文件模式 `BuildCatalog.skills` 同构）、RFC 7396 叠层合并与内容指纹；
- [`unit.md`](unit.md)：定义 `data/units.json` 中单单位除技能本体外的底盘、编队、移动、避障与经济属性，承载具体单位的 `ammo_pools` 与 `skill_slots` 声明；`data/meta.json` 中防御建筑以同构方式声明 `skill_slots`；
- [`fsm.md`](fsm.md)：定义 `behaviors_v1` 声明式战斗状态机。常规攻击循环（索敌、前摇、投射、冷却、装填）运行在本文定义的固定管线快路径；跨状态切换、血量阈值序列限次触发、共享弹药耗尽切换、永久形态接管与延迟死亡爆炸由 `fsm.md` 通过本文约定的槽位接口驱动；
- [`architecture.md`](../simulation/architecture.md)：定义单步阶段顺序、队伍随机流、抢占仲裁、伤害回调与死亡清理总顺序；
- [`mcfr.md`](../mcfr/mcfr.md)：定义录制中单位技能列表、事件槽位号、可见性及快照数值口径；
- [`timeline.md`](../engine/timeline.md)：定义声明槽位到运行时槽位的语义映射（`SkillSlotMeta`）、攻击周期与接管跨度投影。

本契约刻意**不定义**：

- **反导拦截子系统**：拦截目标为飞行弹道且含独立衰减/回复曲线，作为独立子系统维护，仅与本文定义的主槽抢占仲裁接口对接；
- **指挥官战场技能与科技经济表**：分属 `commander_skills.json` 与 `technologies.json`；
- **视觉、动作、枪口骨骼坐标与多语言文案**：归 [`assets/manifest.json`](pack.md#视觉与本地化资产清单assets)，由渲染宿主按 `(unit_slug, slot_id, skill_slug)` 语义键关联。

---

## 完整字段形态

### 分片根结构与标识作用域

`data/skills.json` 为 JSON 对象，顶层仅包含 `skills` 映射，未知字段一律拒绝（`deny_unknown_fields`）。

所有规范标识均须满足正则 `^[a-z][a-z0-9_]*$`，长度 1 至 64 字符，作用域唯一性严格区分如下：

| 标识 | 唯一作用域 |
| --- | --- |
| `skill_slug` | 整包唯一（`data/skills.json` 的 `skills` 映射键） |
| `(unit_slug, slot_id)` / `(construction_slug, slot_id)` | 宿主内唯一（`skill_slots` 映射键） |
| `(unit_slug, ammo_pool)` | 宿主内唯一（`ammo_pools` 映射键） |

同一份 `SkillSpec` 可被多个单位或防御建筑的任意槽位复用。跨表技能引用统一使用规范标识而非数字技能编号：

| 引用位置 | 引用形式 |
| --- | --- |
| `units.<unit>.skill_slots.<slot_id>.skill` | `skill_slug`（指向 `data/skills.json`） |
| `units.<unit>.skill_slots.<slot_id>.unlock.tech` | `tech_slug`（指向该单位在 `technologies.json` 中的科技键） |
| `constructions.<name>.skill_slots.<slot_id>.skill` | `skill_slug`（含 `extra_constructions` 复用同一技能标识） |
| 科技侧扫射强化引用 | `skill_slug` |
| 行为侧槽位绑定、互斥锁与近战切换 | `slot_id` |
| 技能死亡火焰地形共享提供者键 | `skill_slug` |

单位与防御建筑不得声明内联 `attack`、`extra_weapons`、顶层 `explosion`、`main_skill` 或 `ConstructionRow.skill_id`；出现任一旧字段在加载期直接拒绝。防御建筑的基础伤害与有效攻击半角统一由其挂载的 `SkillSpec` 派生。

---

### `SkillSpec` 静态技能资产

每个技能条目由 5 个正交块组成：`targeting`（索敌与交战判定）、`cadence`（攻击节拍与快路径门控）、`delivery`（物理投射形态）、`impact`（命中中心与范围几何，可选）与 `effects`（可组合副作用，可选）。

#### 1. `targeting`（索敌与交战判定）

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `targets` | `{ ground: bool, air: bool }` | 必填 | 可接纳的地面/空中目标域。除 `delivery.type = "gate_production"` 允许 `{ ground: false, air: false }`（此时按地面产兵门控查询）外，两者不得同时为 `false`。 |
| `min_range` | 小数（米） | `0` | 最小有效交战距离（二维中心距离扣除双方碰撞半径后下限为零），须非负且不大于 `range`。 |
| `range` | 小数（米） | 必填 | 技能自身基础射程，须非负。实际有效射程按槽位 `policy.range_source` 与分组规则组合计算。 |
| `attack_half_angle` | 小数（度） | 必填 | 有效攻击半角，范围 `[0, 360]`；`>= 360` 表示全向无转向限制。 |
| `lock_target` | 布尔 | 必填 | 弹道/攻击是否锁定当前目标。 |
| `quick_switch_target` | 布尔 | 必填 | 周期性索敌是否允许在不退出攻击状态的前提下切换仍存活目标。 |
| `melee` | 布尔 | `false` | 近战标记，驱动近战分支、目标筛选分类与固定近战射程语义。 |
| `crosses_shields` | 布尔 | `false` | 是否穿透能量护盾直接作用于盾内目标。 |
| `extra_shield_range` | 小数（米） | `0` | 检索阻挡能量护盾时的额外射程加值，须非负。 |

#### 2. `cadence`（攻击节拍与快路径门控）

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `timing` | `AttackTiming` | 必填 | 攻击节拍参数，单位均为秒，各项均须非负：`interval`（基础攻击间隔；仅 `delivery.type = "gate_production"` 或含 `on_cast.self_destruct` 的 `instant` 允许为 `0`，其余须 `> 0`）、`interval_offset`（确定性随机抖动上界，非阶段；为 `0` 时不消费随机数）、`initial_cooldown`、`prepare`、`attack_point`、`backswing`、`cooling`。当 `attack_point + backswing > interval` 时，内核按比例压缩两者以适配有效攻击间隔。 |
| `magazine` | `{ capacity: u32, reload: f64 }` | 省略 | 可选弹匣配置（`capacity >= 1`，`reload >= 0`）。每次攻击判定提交扣减 `1` 发，打空后进入 `Reloading` 等待 `reload` 秒。 |
| `gate` | `CadenceGate` | 省略 | 可选快路径开火前置门控，仅在空闲态准备起手时求值。省略表示无快路径门控。 |

`gate` 为标记联合（`type`）：

- **`around_enemy_count`**：
  - `select_radius`（小数米，`> 0`）、`target_count`（`u32 >= 1`）。
  - 判定规则：要求本槽已持有有效攻击目标且该目标在攻击射程内、无其他抢占、主槽处于精确静止窗口（见[主槽静止窗口与抢占仲裁](#主槽静止窗口与抢占仲裁)）；查询敌方单位空间索引中方形候选集，筛选同时满足**存活**、**`Visibility::Normal`**、**符合本技能 `targeting.targets` 域**且**三维中心距离减去目标自身碰撞半径（不扣除施法者碰撞半径）不大于 `select_radius`** 的敌方单位；数量达到 `target_count` 时门控成立。
  - 仅允许与槽位 `scheduling.kind = "transient_preemptive"` 组合；起手时锁定主槽并重新搜索自身目标，每次抢占仅完成一次攻击即回到空闲态。

#### 3. `delivery`（纯物理投射形态）

`delivery` 为标记联合（`type`），决定攻击如何从施法者抵达结算点或结算对象：

| `type` | 字段与语义 |
| --- | --- |
| `projectile` | 实体弹道：`count`（`u32 >= 1`）、`release_interval`（秒，`>= 0`）、`speed`（米/秒，`> 0`）、`target_offset_radius`（米，`>= 0`；非零时须 `>= 0.01 m`）、`evenly_allocate_targets`（布尔）、`extra_search_range`（米，`>= 0`）、`pre_flight_height`（米，`>= 0`）、`simulated_motion`（布尔）、`interceptible`（布尔）、`max_life`（`i64 >= 0`；`interceptible = true` 时须 `> 0`）。每枚弹道命中或落地时按单次命中管线结算 `effects.on_hit`。 |
| `instant` | 瞬发结算，无飞行实体。按 `impact` 指定的几何中心与可选扩散波直接进入命中管线；若 `effects.on_cast` 含 `self_destruct`，则仅投递 `skill_release` 而不执行普通 `on_hit` 管线。 |
| `laser` | 持续锁定递增光束：`damage_multipliers`（非空正有限小数数组）。须在 `effects.on_hit` 声明 `damage`。首次攻击判定使用下标 `0`，连续攻击状态内按 `attack_count` 递增查表（超出表长取末项）；离开攻击状态时 `attack_count` 重置为 `-1`；分组子槽各自独立持有 `attack_count`；MCFR 攻击力快照始终读取第 `0` 阶常规基础口径。 |
| `control_beam` | 持续控制射线：`warmup_attack_count`（`u32 >= 1`）、`warmup_damage_multiplier`（正有限小数）、`keeps_buffs`（必填 `u32[]`，易主后保留的增益编号，可为空数组）。须在 `effects.on_hit` 声明 `damage` 作为控制进度基数。对可控制单位推进共享控制进度（预热边界 `attack_count <= warmup_attack_count`，单跳预热推进下限为 `1`；多条射线共同累计进度，最后一条离开时清零；进度达到目标剩余生命时在单位更新前完成易主并归属首条注册射线持有方）；对控制免疫单位、建筑与阻挡盾转入普通伤害路径并乘以 `0.3` 定点倍率。同一跳对可控制单位不同时扣除常规生命。 |
| `sweep` | 条带扫射（仅允许挂载于 `role = "main"` 槽位）：`perpendicular`（布尔）、`length`（`u32 > 0`，米）、`width`（`u32 > 0`，米）、`sweeps`（`u32`，v1 限定为 `1`）、`damage_times`（`u32 >= 1`）、`damage_interval`（秒，`> 0`）、`damage_delay`（秒，`>= 0`）、`hit_caps`（`{ radius: f64, hits: u32 }[]`，按 `radius` 严格升序）。目标命中上限取首条满足 `target_radius <= radius` 的 `hits`（含等号），超出末项时上限为 `9999`；单次完整施法结束后重置计数并投递攻击完成回调；沿条带分段受战场护盾拦截边界约束；科技扫射强化与 EMP 状态在每次施法建立条带时读取。 |
| `gate_production` | 门控持久产兵线：`line` 对象包含可选 `source_id`（`i32 > 0`，用于 MCFR `ProductionLineState.source_id` 与共享产兵偏移游标标识；省略时回退至解锁科技编号或槽位 `order`）、`unit`（目标单位 slug）、`level`（`"parent"` 或正整数）、`max_batch`（`u32`，`0` 表示无上限）、`max_alive`（`u32`，`0` 表示无上限）、`per_time`（`u32 >= 1`）、`interval`（小数秒，`> 0`）、`appear`（小数秒，`>= 0`）、`frame`（`"parent"` \| `"parent_body"`）、`offsets`（非空 `{ x: f64, y: f64 }[]`，右向/前向米制偏移）。详见[门控产兵线语义](#门控产兵线语义)。 |

#### 4. `impact`（命中中心、可见性与范围几何）

`impact` 独立于 `damage` 效果，为零伤害范围增益、扩散波、地形与自爆提供唯一的作用范围定义。省略时等价于 `{ "origin": "target", "splash_radius": 0, "windup_interrupt": "target_and_angle", "retained_reaches_stealth": false, "shield_blocks_center": true }`。

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `origin` | `"target"` \| `"self"` | `"target"` | 结算圆心：`target` 以锁定目标/落点为中心；`self` 以施法者位置为中心。 |
| `splash_radius` | 小数（米） | `0` | 范围作用半径，`0` 表示单体；非负。扩散波、范围增益、缺省半径地形及自爆均读取此字段作为作用范围及 MCFR `splash_range`。 |
| `windup_interrupt` | `"target_and_angle"` \| `"uninterruptible"` | `"target_and_angle"` | 前摇期间目标复查策略：`target_and_angle` 在目标失效或越出攻击半角时中断；`uninterruptible` 在已提交前摇阶段不因目标失效或转角中断。 |
| `retained_reaches_stealth` | 布尔 | `false` | 明确区分三阶段可见性：① **初始索敌（acquisition）**一律仅选 `Visibility::Normal`；② **已持目标可达性检查（retained target）**在 `retained_reaches_stealth = true` 时允许继续保持 `Visibility::Stealth` 目标；③ **范围候选筛选（splash）**一律排除 `Visibility::Hide` 并可命中范围内的 `Stealth` 单位。 |
| `shield_blocks_center` | 布尔 | `true` | 为 `true` 时，存在有效阻挡能量护盾则优先以盾交点作为命中中心（高于 `origin = "self"`）；为 `false` 时跳过盾心优先，直接按 `origin` 确定中心（如近身旋风）。 |
| `wave` | `{ interval: f64, step_radius: f64 }` | 省略 | 仅允许用于 `delivery.type = "instant"` 且 `splash_radius > 0`。以 `interval` 秒（`> 0`）为周期、每圈向外扩张 `step_radius` 米（`> 0`），共执行 `ceil(splash_radius / step_radius)` 次脉冲与一次结束回调。**创建扩散波时立即冻结波心位置、初始瞄准目标与完整 `splash_radius`**，后续脉冲不随施法者移动；每圈半径钳制至 `splash_radius`，已命中目标在后续圈中去重，不强制将初始瞄准目标加入列表；施法者死亡后停止后续脉冲；阻挡盾按完整 `splash_radius` 与初始瞄准目标判定。 |

#### 5. `effects`（可组合副作用管线）

`effects` 包含三个可选有序数组，默认均为空数组：

- `on_cast`：攻击判定点（`attack_point`）复查通过后执行一次；
- `on_hit`：每次命中/落点或扩散波每圈结算时按确定性管线执行；
- `on_kill`：由本技能造成击杀时，按命中顺序对每次有效击杀执行。

| `type` | 允许阶段 | 字段与语义 |
| --- | --- | --- |
| `damage` | `on_hit` | 主伤害效果（单技能 `on_hit` 至多 1 条）：<br>- `amount`（必填）：伤害基数来源，见下表；<br>- `shield_override`（可选非负整数）：命中**阻挡能量护盾或单位个人护盾**时**替代**普通伤害的专用破盾值；声明后即使常规伤害为 `0`，索敌仍可锁定护盾；<br>- `ignites_oil`（布尔，默认 `false`）：命中范围触及油污地形时将其点燃；<br>- `projectile_strength`（整数，默认 `0`）：建筑/晶柱碰撞强度分级。 |
| `apply_buff` | `on_cast` / `on_hit` / `on_kill` | 施加增益/减益（`on_cast` 与 `on_kill` 均作用于施法者自身，v1 禁止向已死亡目标写入 Buff；`on_hit` 消费本次命中的有序单位列表，单技能 `on_hit` 至多 1 条直接 `apply_buff`）。字段为完整 `SkillBuffSpec`。 |
| `spawn_terrain` | `on_cast` / `on_hit` / `on_kill` | 在结算中心生成战场地形（单技能 `on_hit` 至多 1 条）：<br>- `kind`: `"fire"` \| `"oil"` \| `"fog"` \| `"acid"`；<br>- `radius`（可选小数米，`> 0`；省略时沿用 `impact.splash_radius`，两者不得同时为 `0`）；<br>- `life_time`（小数秒，`fire` 必填且 `> 0`）；<br>- `fire_life_time`（小数秒，`oil` 必填且 `> 0`，油污被点燃后的燃烧时长）；<br>- `rounds`（正整数，默认 `1`，按回合存续地形的持续回合数）；<br>- `attack_range_rate`（可选小数，仅无 `buff` 的 `fog`）；<br>- `buff`（可选 `SkillBuffSpec`，`oil` 必填、`fog`/`acid` 可选）：地形光环自带状态，与直接 `apply_buff` 独立。 |
| `self_destruct` | `on_cast` | 仅用于 `delivery.type = "instant"`、`impact.splash_radius > 0` 且 `effects.on_hit` 为空；单技能至多 1 条。向绑定本槽位的 [`behaviors_v1`](fsm.md) 状态机投递一次 `skill_release`（状态机在清零生命前捕获剩余生命、保留当步移动并在最终位置结算延迟死亡效果）。必填 `explosion` 参数块：<br>- `attack_base`（非负整数，默认 `0`；`basis = "attack"` 时须 `> 0`）：本槽 1 级静态攻击基数，参与等级缩放、槽位属性修正与 MCFR `attack_damage` 快照；<br>- `amount`：`{ kind: "flat", value: i64 }` 或 `{ kind: "owner_stat", basis: "attack" \| "max_life" \| "current_life", multiplier: f64 }`；<br>- `friendly_fire`（布尔）；<br>- `dead_fire`（可选 `{ life_time: f64, radius: f64 }`）。 |

##### `damage.amount` 伤害基数模型

| `kind` | 字段 | 精确计算语义 |
| --- | --- | --- |
| `flat` | `value: i64`（`>= 0`） | 1 级静态基础伤害，先乘持有者等级，再进入本槽位属性修正管线。 |
| `by_level` | `values: i64[]`（非空，各项 `>= 0`） | 按持有者 1-based 等级查表（超出表长取末项；单元素表示全等级恒定）作为基础伤害，再进入本槽位属性修正管线。 |
| `rate_of_main` | `rate: f64`（正有限小数） | 仅允许用于 `role = "extra"` 槽位，且宿主主槽必须声明 `amount.kind = "flat"` 的主 `damage`。计算顺序严格固定为：**① 读取宿主主槽未经属性修正的 1 级静态基础伤害 × 单位等级 → ② 乘以量化后的 Q32.32 `rate` 并向零截断为整数 → ③ 进入本副槽自身的属性修正管线 → ④ 按实际目标域结算最终伤害**。 |

##### `SkillBuffSpec`（可读十进制字段）

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `id` | `u32` | 必填 | 包内增益编号（叠加去重、MCFR `BuffState.buff_id` 与 EMP 识别）。 |
| `duration` | 小数（秒） | 必填 | 持续时间，`>= 0`。 |
| `step_time` | 小数（秒） | `0` | 周期跳动间隔，`>= 0`；`0` 表示非周期。 |
| `divide` | `i32` | `0` | 增益分组编号。 |
| `additive` | 布尔 | `false` | 是否允许同源叠加。 |
| `debuff` | 布尔 | `false` | 是否标记为减益。 |
| `invincible` | 布尔 | `false` | 是否赋予无敌。 |
| `disable_technology` | 布尔 | `false` | 是否施加科技禁用（EMP 压制）。 |
| `move_speed_value` | 小数（米/秒） | `0` | 物理移速加值。 |
| `move_speed_rate` | 小数（倍率） | `0` | 移速比例修正（如 `-0.55`）。 |
| `amplify_damage_rate` | 小数（倍率） | `0` | 易伤比例修正（如 `0.3`）。 |
| `attack_range_value` | 小数（米） | `0` | 物理射程加值（如 `-20`）。 |
| `attack_range_rate` | 小数（倍率） | `0` | 主武器射程比例修正（如 `-0.35`）。 |
| `extra_attack_range_rate` | 小数（倍率） | `0` | 额外武器射程比例修正（如 `-0.35`）。 |
| `current_life_rate` | 小数（倍率） | `0` | 写入时一次性按当前生命比例增减（如 `-0.2`）。 |

---

### 单位与建筑挂载契约（`skill_slots` 与 `ammo_pools`）

单位与防御建筑的硬件挂点、解锁条件、调度策略、修正路由与共享弹药池声明在 `units.<unit>.skill_slots`、`units.<unit>.ammo_pools` 与 `constructions.<name>.skill_slots` 中。

`skill_slots` 与 `ammo_pools` 均必须为 **JSON 对象**（禁止使用数组），确保 RFC 7396 叠层可按键单点补丁或置 `null` 删除。

#### 宿主共享弹药池 `units.<unit>.ammo_pools`

每个键为宿主内唯一的 `ammo_pool` 标识，条目结构如下：

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `base` | `u32`（`>= 1`） | 必填 | 基础弹药容量。 |
| `bonus_by_slot` | `Map<slot_id, u32>` | `{}` | 当宿主同时解锁指定槽位时累加的附加容量（开战装配期结算一次总容量）。 |

#### `SkillSlotSpec` 字段

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `order` | `i32` | 必填 | 同宿主内全序键（不得重复），决定单步更新分段、初始间隔抽样顺序与同阶段抢占决胜顺序。 |
| `role` | `"main"` \| `"extra"` | 必填 | 槽位角色。可攻击单位有且仅有 1 个 `main` 槽；防御建筑至多 1 个 `main` 槽且无 `extra` 槽。 |
| `skill` | `skill_slug` | 必填 | 引用 `data/skills.json` 中的技能标识。 |
| `unlock` | `"always"` \| `{ "tech": "<tech_slug>" }` | `"always"` | 装配条件。`role = "main"` 必须为 `"always"`。 |
| `initial_state` | `"active"` \| `"gated"` \| `"locked"` | `"active"` | 开战初始状态：`active` 自主索敌并开火；`gated` 保持空闲索敌，仅在 `behaviors_v1` 于 `slot_start_check` 授权后起手；`locked` 初始处于 `SkillState::Locked` 且不索敌，须由 `behaviors_v1` 解锁。`role = "main"` 必须为 `"active"`。 |
| `deferred_on_travel` | 布尔 | `false` | 仅在 **`role = "extra"` 且宿主处于行进/传送状态（`owner.travelling = true`）** 时生效：传送期间暂不注册该槽、不抽样初始间隔、不注册命中效果监听器且不投影至 MCFR；抵达激活后按 `order` 插入槽表、独立抽样初始间隔并赋予空命中提供者顺序。正常部署单位上的该槽直接按常规流程装配。 |
| `scheduling` | `SlotScheduling` | 见下文 | 跨槽宏观调度策略（标记联合 `kind`）。 |
| `topology` | `WeaponTopology` | 必填 | 底盘炮口挂点、子槽切分、射界与转向参数。 |
| `overrides` | `SlotOverrides` | 省略 | 仅允许用于 `scheduling.kind = "join_group"`，支持 `range_offset: f64`（相对主槽有效射程增量，米，默认 `0`）与 `attack_half_angle: f64`（度）。 |
| `policy` | `SlotPolicy` | 见下文 | 属性修正路由、射程组合、EMP 策略与共享弹药池绑定。 |

#### `scheduling`（跨槽宏观调度）

| `kind` | 参数 | 语义 |
| --- | --- | --- |
| `primary` | 无 | 仅允许用于 `role = "main"`。持有初始移动驱动权（受单位 `mech_search` 约束）。 |
| `independent` | 无 | 独立索敌与开火，不干扰主槽状态。 |
| `join_group` | `target_slot: slot_id`（须指向 `role = "main"` 且 `topology.layout = "group"` 的槽位） | 作为附加子槽并入主槽分组；引用的 `skill` 以及 `topology.{per_skill, fusillade, allow_same_target}` 须与主槽一致，仅允许通过 `overrides` 指定 `range_offset` 与 `attack_half_angle`。非齐射组子槽独立推进准备/攻击/冷却，齐射组（`fusillade = true`）随核心槽同步释放。 |
| `side_arm` | `anchor_slot: slot_id`（须指向 `role = "main"` 槽位）、`search_range: f64`（`>= 0`）、`fire_delay: f64`（`>= 0`） | 每个锚定槽至多绑定 1 个 `side_arm`。锚定槽开始一击时即交出开火回合并启动 `fire_delay` 倒计时；副手以锚定槽当前（或上一）锁定目标为中心，优先保持现有合法目标，否则在 `search_range` 米内检索同空地域替代目标；副手禁用、锁定、冷却、装填或目标越出攻击范围时立即交回回合。 |
| `transient_preemptive` | `preempts: slot_id`（须指向 `role = "main"` 槽位） | 快路径临时抢占：仅当主槽处于静止窗口且主槽抢占仲裁空闲时离开 Idle，起手时获取主槽锁并重新索敌，回到 Idle 时释放锁。适用于 `around_enemy_count` 与 `gate_production`。 |
| `fsm_controlled` | 无 | 启停、抢占锁获取/释放与移动驱动切换完全由 [`behaviors_v1`](fsm.md) 通过槽位原语控制（须存在匹配的 FSM 绑定）。 |

#### `topology`（硬件挂点与子槽展开）

物理炮口索引（`weapon_index`）与声明槽位为**多对多**关系（多个槽位可共用炮口，无物理炮口槽位声明必填的 `indices: []`）。

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `layout` | `"single"` \| `"group"` \| `"standalone"` | 必填 | `single` 合并为 1 个运行时槽位；`group` 按 `per_skill` 切分为共享组态的联动子槽（**单子槽退化规则**：仅独立装配的 `role = "extra"` 分组槽在切分结果恰为 `1` 个子槽时退化为非分组单槽；`role = "main"` 的 `group` 槽即使仅有 `1` 个子槽仍保留分组语义）；`standalone` 按 `per_skill` 切分为完全独立索敌的子槽。 |
| `indices` | `i32[]` | 必填 | 原生炮口索引列表（同槽位内不得重复）；仅 `single` 允许空数组。 |
| `per_skill` | `u32` | 必填 | 每个展开子槽控制的炮口数。`indices` 为空时须为 `0`；`single` 且 `indices` 非空时须等于 `indices.len()`；`group`/`standalone` 须满足 `per_skill >= 1` 且整除 `indices.len()`。 |
| `fusillade` | 布尔 | 仅 `group` 必填 | 子槽是否与核心槽锁步齐射。 |
| `allow_same_target` | 布尔 | 仅 `group` 必填 | 组内不同子槽是否允许锁定同一目标；为 `false` 时触发同目标让渡与重选。 |
| `mount` | `"default"` \| `"mech"` \| `"mech_body"` | `"default"` | 挂载旋转参考：存在活跃独立炮塔（`has_body = true` 且未禁用）时，**`default` 与 `mech_body` 均跟随炮塔朝向**，`mech` 跟随底盘朝向；对带 `arcs` 的受限射界武器，仅 `mech_body` 以炮塔朝向为射界父轴，其余以底盘朝向为射界父轴。 |
| `rotation_speed` | 小数（度/秒） | 省略 | 独立炮塔转向速度（`> 0`）；省略时沿用单位 `rotate_speed`。 |
| `fixed_to_body` | 布尔 | `false` | 武器持有独立变换，持锁更新时朝向贴合底盘。 |
| `arcs` | `{ default: i32, left?: i32, right?: i32 }[]` | 省略 | 逐炮口静息默认角与左右射界（度）；声明时长度须等于 `indices.len()`。 |
| `default_rotation_search` | 布尔 | `false` | 索敌评分以 `arcs` 静息默认朝向为基准；为 `true` 时须同时声明 `arcs`。 |

#### 防御建筑宿主约束

`constructions.<name>.skill_slots` 仅允许声明至多 1 个 `role = "main"` 槽位，且须满足以下 v1 白名单约束：

- `unlock = "always"`、`initial_state = "active"`、`deferred_on_travel = false`、`scheduling = { "kind": "primary" }`；
- `topology.layout` 仅允许 `"single"` 或单子槽 `"standalone"`，且 `indices.len() == 1`、`per_skill == 1`；
- `delivery.type` 仅允许 `"projectile"`，且 `count == 1`、`target_offset_radius == 0`、`evenly_allocate_targets == false`、`pre_flight_height == 0`；
- `cadence.timing` 的 `initial_cooldown`、`prepare`、`attack_point`、`backswing`、`cooling` 均须为 `0`（允许配置 `magazine`）；
- 不允许声明 `wave`、`self_destruct`、`gate_production` 或 `ammo_pool`。

---

## 命中与效果结算语义

### 单次命中确定性管线

为保证单管线伤害、护盾、增益、地形与回调严格确定，v1 规范对 `effects.on_hit` 施加以下结构约束：至多 1 条 `damage`、至多 1 条直接 `apply_buff`、至多 1 条 `spawn_terrain`（超额声明静态拒绝）。

单次命中（或扩散波单圈、扫射单段）按以下不可重排顺序结算：

1. **解析命中中心**（严格优先级）：
   - 若存在有效阻挡能量护盾且 `impact.shield_blocks_center == true`，以盾交点为中心；
   - 否则若 `impact.origin == "self"`，以施法者当前位置与物理高度层为中心（扩散波使用创建时冻结的波心）；
   - 否则以目标位置（或弹道落点）为中心。
2. **单体被护盾吸收分支**（`impact.splash_radius == 0` 且命中能量护盾）：
   - 护盾扣除 `damage.shield_override`（若声明）或常规伤害值；
   - 以空单位列表分发命中回调，随后结算二次伤害；
   - 不向单位写入直接 `on_hit.apply_buff`；若声明 `on_hit.spawn_terrain`，按地形规则在命中中心生成一次。
3. **普通与范围命中分支**：
   - 按确定性空间检索顺序生成有序目标集（一律排除 `Visibility::Hide`），先结算覆盖范围内阻挡护盾并过滤受护盾保护的目标；
   - 对剩余目标逐个结算 `damage`（对携有有效个人盾的单位优先适用 `damage.shield_override`；**零伤害不短路**，即使 `damage` 省略或有效伤害为 `0`，符合条件的目标仍按序记入 `struck.targets`）；若 `damage.ignites_oil == true`，点燃作用范围内已有油污地形；
   - 按单位注册顺序分发命中回调（`main_hit`、`lethal_hit`、`buff_hit`、吸血、链式伤害）与二次伤害；
   - 若声明直接 `on_hit.apply_buff`，按 `struck.targets` 有序列表逐单位写入；
   - 若声明 `on_hit.spawn_terrain`，在本次命中中心**执行一次**地形生成；
   - 若声明 `effects.on_kill`，在对应击杀的 `lethal_hit` 之后，按命中顺序对每次归属本宿主的击杀执行（作用于施法者自身或在击杀位置生成地形）；
   - 本步死亡清理与延迟死亡效果在步尾统一结算。

### 门控产兵线语义

`delivery.type = "gate_production"` 在开战装配阶段为宿主建立 1 条持久产兵线（而非在 `attack_point` 临时创建）：

- **初始状态**：开战时 `counter = interval_ticks`（首次允许更新即到期）、门控状态为 `Open`；
- **门控与计时推进**：
  - 产兵线更新位于每步的弹道、反导与传送到达之后、延迟死亡效果之前；
  - 仅在产兵门控检查时，若产兵线已启用、未达批次及存活上限且 `counter + 1 >= interval_ticks`，才根据主槽静止窗口将门控置为 `Gate::Open` 或 `Gate::Locked`；**未到期时不得仅因主槽忙碌而锁定产兵线**。处于 `Gate::Locked` 状态时阻止 `counter` 继续推进；
  - 当达到 `max_alive` 存活上限（`full`）或宿主已死亡时，停止 `counter` 推进且禁止产出；
  - **EMP 压制（`enabled = false` 且门未锁）仅禁止实际生成，只要未满员且未达总批次数上限，`counter` 继续每步累加**；EMP 恢复后若已到期且门控条件满足则立即放行产出；
  - 仅当无临时/永久抢占、产兵线启用、下一批次到期、未达 `max_batch`/`max_alive` 上限且主槽处于静止窗口时，本槽离开 Idle 并放行当批生成；攻击释放本身不造成任何伤害；
- **归属与回收**：宿主死亡后停止新批次产出，已产出单位继续存活；宿主易主后新批次归属当前阵营；子单位死亡回调扣减对应产兵线的存活计数。

### 单位级地面火累加语义

当同一单位装配一个或多个带有燃烧时长（`spawn_terrain.kind = "fire"` 的 `life_time` 或 `kind = "oil"` 的 `fire_life_time`）的副槽时：

- 各燃烧副槽的半径与燃烧时长在装配阶段累加至单位级 `GroundFireRange` 与 `GroundFireLifeTime` 属性通道；
- `fire` 地形生成时读取该单位级通道，首次请求缓存单位地面火提供者；`oil` 地形仍按自身半径与点燃后时长结算；
- 若单位同时携带主技能火焰强化科技与燃烧副槽，装配期 fail-closed 拒绝该未定义叠加组合。

---

## 属性修正与数值量化矩阵

### 射程组合与组内偏移互斥规则

战斗索敌查询与 MCFR `attack_range` 快照共享同一有效基础射程计算公式（设主槽有效射程为 `R`）：

| 槽位 / 子槽类型 | 有效基础射程公式 | 自身射程覆写 |
| --- | --- | --- |
| `role = "main"` 单槽 / `standalone` / `group` 核心槽 | `targeting.range` | 按 `range_channel` 读取（`melee = true` 固定不读） |
| `role = "main"` `group` 原生非核心子槽 | `R + 10 m` | 跟随主槽 `R`（不适用于 `standalone`） |
| `scheduling.kind = "join_group"` 并入子槽 | `R + overrides.range_offset`（省略默认 `+0 m`；**替代**默认 `+10 m`，不叠加） | 跟随主槽 `R`，禁止再声明 `policy.range_source = main_plus_offset` |
| 其他 `role = "extra"` 槽位（`range_source = own`） | `targeting.range` | 按 `range_channel` 读取（`melee = true` 固定不读） |
| 其他 `role = "extra"` 槽位（`range_source = main_plus_offset`） | `R + offset` | 跟随主槽 `R` |

### 槽位修正路由策略（`policy`）

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `modifiers` | 预设字符串（`"main"` \| `"extra"` \| `"isolated"`）或显式对象 | 主槽与 `join_group` 槽 `"main"`，其余副槽 `"extra"` | 属性修正与回调路由矩阵，详见下表。显式对象可省略字段，省略项按对应默认预设填充。`join_group` 的 `hit_callbacks` 固定为 `"main"`，与之冲突的声明在静态校验期直接拒绝。 |
| `range_source` | `{ kind: "own" }` \| `{ kind: "main_plus_offset", offset: f64 }` | `{ kind: "own" }` | 射程来源；`main_plus_offset` 仅允许用于非 `join_group` 的副槽。 |
| `emp` | `"disableable"` \| `"immune"` | 主槽 `"immune"`，副槽 `"disableable"` | 唯一 EMP 压制权威声明；与解锁科技的科技禁用豁免标志冲突时加载期拒绝。 |
| `ammo_pool` | 可选 `ammo_pool` 标识 | 省略 | 绑定到宿主 `units.<unit>.ammo_pools` 中声明的共享弹药池。 |

`policy.modifiers` 显式对象允许取值与预设展开表：

| 字段 | 允许取值 | `"main"` | `"extra"` | `"isolated"` | 语义 |
| --- | --- | --- | --- | --- | --- |
| `attributes` | `"main"` \| `"own"` | `"main"` | `"own"` | `"own"` | `"main"` 继承主槽完整技能数值通道（伤害、间隔、溅射、最小射程、弹道速度/耐久/弹数、目标域与锁目标修正，不含 `invert_air` 重复写入）；`"own"` 仅读自身独立通道。 |
| `equipment` | `"main"` \| `"extra"` \| `"none"` | `"main"` | `"extra"` | `"none"` | 装备修正接纳范围：`main` 全接纳、`extra` 仅含额外技能标志、`none` 隔离装备。 |
| `energy_tower` | `bool` | `true` | `true` | `true` | 是否接收能量塔技能修正。 |
| `skill_effects` | `"main"` \| `"extra"` \| `"main_and_extra"` | `"main"` | `"extra"` | `"extra"` | 匹配科技/装备的 `main_skill_effect` / `extra_skill_effect` 作用域。 |
| `hit_callbacks` | `"main"` \| `"extra"` \| `"corrected_main"` | `"main"` | `"extra"` | `"extra"` | 命中回调归属：`main` 接收全部主命中回调；`corrected_main` 参与 `lethal_hit` 等主修正域回调但不投递 `main_hit`；`extra` 仅走副槽回调。 |
| `range_channel` | `"main"` \| `"extra"` \| `"none"` | `"main"` | `"extra"` | `"extra"` | 射程比例 Buff 通道（`attack_range_rate` / `extra_attack_range_rate` / 忽略）。 |
| `invert_air` | `bool` | `true` | `true` | `true` | 是否接收域切换与装备的对空目标反转写入。 |

> **拓扑决定的事件归属**：`join_group` 的 `modifiers` 默认按 `"main"` 预设展开且 `hit_callbacks` 固定为 `"main"`（随主槽组接收组内命中回调）；但 `main_attack_performed` 仅由 `role = "main"` 自身原生槽位投递，科技并入的 `join_group` 子槽仍按声明角色排除该事件，且 EMP 压制由其自身解锁科技独立控制。若某来源向副槽写入内核未定义的属性索引，装配期 fail-closed 拒绝。

### 十进制字段量化矩阵

所有 JSON 数字按 IEEE-754 `f64` 解析并严格拒绝 NaN、无穷大、越界值与要求为正但量化后退化为零的数值；最近取整一律采用半值远离零（`f64::round`）；禁止写入原生 Q32.32 原始整数：

| 字段类别 | 覆盖字段 | 量化规则与计算顺序 |
| --- | --- | --- |
| 通用空间（米） | `range`、`min_range`、`extra_shield_range`、`splash_radius`、`step_radius`、`select_radius`、`search_range`、`extra_search_range`、`pre_flight_height`、`radius`、`offsets.*`、`overrides.range_offset`、`policy.range_source.offset`、`buff.attack_range_value`、`buff.move_speed_value`（米/秒）、`projectile.speed`（米/秒） | 量化至 `1 mm` 整数格（`round(v * 1000)`），经统一比例换算为 Q32.32；`target_offset_radius` 非零时按 `1 cm` 散布格量化。 |
| 通用时间（秒） | `timing.*`、`magazine.reload`、`release_interval`、`wave.interval`、`side_arm.fire_delay`、`buff.duration/step_time`、`line.interval/appear`、`terrain.life_time/fire_life_time` | 量化至 `0.0005 s`（`1/2000 s`）整数格 → 截断为 Q32.32 秒 → 除以内核逻辑步长常量 `LOGIC_DELTA_RAW`（`0x0CCC_CCCC`，名义 `20 Hz`）取整数逻辑步。 |
| 扫射专用参数 | `sweep.damage_interval`、`sweep.damage_delay`、`sweep.hit_caps[].radius` | 直接按 `trunc(v * 2^32)` 向零截断为 Q32.32；其中 `damage_interval` 再除以 `LOGIC_DELTA_RAW` 换算为整数帧间隔，`damage_delay` 保留 Q32.32 并在每步扣减 `LOGIC_DELTA_RAW`。 |
| 角度（度） | `attack_half_angle`、`rotation_speed`（度/秒）、`arcs.*`、`overrides.attack_half_angle` | 量化至 `0.001°`（毫度）整数格。 |
| 增益比例倍率 | `buff.move_speed_rate`、`buff.amplify_damage_rate`、`buff.attack_range_rate`、`buff.extra_attack_range_rate`、`buff.current_life_rate`、`spawn_terrain.attack_range_rate` | `trunc(v * 2^32)`（**向零截断**为 Q32.32 原始整数，例如 `-0.35 → -1503238553`、`-0.55 → -2362232012`、`0.3 → 1288490188`）。 |
| 普通伤害与预热倍率 | `damage.amount.rate_of_main.rate`、`control_beam.warmup_damage_multiplier`、`explosion.amount.multiplier` | `round(v * 2^32)`（最近取整为 Q32.32），与整数基数作 Q32.32 乘法后向零截断（例如 `3560 × round(1.4 × 2^32) >> 32 = 4983`）；控制射线预热结果下限为 `1`。 |
| 激光递增倍率 | `laser.damage_multipliers[]`（含搭配 `rate_of_main` 时的原始浮点 `rate`） | 保留 IEEE-754 `f64` 精度，按 `(base_lv as f64 * rate * multiplier).trunc() as i64` 截断后再进入属性修正管线。 |
| FSM 血量比例阈值 | `gated` 限次阈值 vs 永久接管阈值 | 限次阈值使用 `trunc(v * 2^32)`，永久血量阈值使用 `round(v * 2^32)`；两者比较均采用 `43` 个 Q32.32 原始单位容差。 |

---

## 调度、抢占与状态机接口

### 节拍、随机流与三种计数粒度

- **三种计数粒度**：
  1. `cadence.magazine`：每次攻击判定复查通过（blow committed）扣减 `1`；
  2. `policy.ammo_pool`：弹道技能按**每枚实际成功生成的弹道**扣减 `1`（非弹道技能按攻击判定提交扣减 `1`）；
  3. 限次触发计数（如血量阈值技能）：在 `slot_blow_committed` 更新，前摇中断不扣次。
- **初始时钟与随机流顺序**：
  - 所有在开战时注册的槽位（包含 `active`、`gated` 与 `locked`，仅跳过满足 `deferred_on_travel && owner.travelling` 的槽位）均完成初始攻击间隔抽样与时钟初始化；
  - 初始抽样严格按**单步更新顺序**遍历：`order < main.order` 的副槽（升序）→ 主槽及分组成员 → `order > main.order` 的副槽（升序）；`interval_offset == 0` 时不消费队伍随机流，非零抽样结果至少 `1` 步；攻击时钟初始处于就绪位置；
  - 普通齐射在建立释放序列时按整批弹数预抽样散布偏移，再按炮口拓扑执行偏移分配与释放排序（随机数抽取顺序不得由实际出膛顺序反推）；均匀分配目标的弹道遵循其独立目标分配与散布抽样路径；完整步序与随机流分配委派至 [`architecture.md`](../simulation/architecture.md)。

### EMP 生命周期状态矩阵

当 `policy.emp == "disableable"` 的槽位受到科技禁用压制时，各生命周期行为严格定义如下：

| 所处状态 | EMP 压制期间行为 |
| --- | --- |
| `Idle` | 停止索敌与起手，不开启新攻击。 |
| `Prepare` | 中断未提交前摇并回退至 `Idle`。 |
| 已提交判定（Pending） | 允许已完成复查的本次释放按既定步号完成。 |
| 连发途中 | 已提交连发按原定释放序列完成，不再开启下一轮。 |
| 已发射在空弹道 | 不因后续 EMP 取消，采用**混合快照语义**：发射时固定来源/槽位/发射阵营/飞行与拦截状态，**命中落点时实时求值有效攻击力（按受击目标域）、有效溅射半径与实时护盾**。 |
| `Reloading` | 装填状态维持，不开启新攻击。 |
| 正在 `transient_preemptive` | 在当前攻击回合间结束并返回 `Idle`，立即释放主槽抢占锁。 |
| 永久接管已激活 | 按对应 [`fsm.md`](fsm.md) 状态机是否带 `tech_enabled` 守卫决定；免压制形态不自动撤销。 |
| `gate_production` 产兵线 | 禁止实际生成，但只要门未锁、未满员且未达总批次上限，**计时器 `counter` 继续推进**；恢复后若已到期且门控成立即放行产出。 |
| MCFR 投影 | 压制期间该槽 `enabled = null`；恢复后重新输出状态快照。 |

### 主槽静止窗口与抢占仲裁

- **精确主槽静止窗口（`main_at_rest`）**：当且仅当主槽处于以下三种状态之一时成立：
  1. `SkillState::Idle { .. }`；
  2. `SkillState::Attack(Blow::Waiting)` 且 `perform_count > 0 && performer.done()`；
  3. `SkillState::Attack(Blow::After { finish_step })` 且 `finish_step <= current_step`。
- **唯一主槽抢占锁**：同一单位维护唯一主槽抢占锁，记录当前持有者（`transient_preemptive` 槽、`fsm_controlled` 槽或独立反导拦截子系统）与抢占级别（`transient` / `permanent`）。任意时刻至多一个持有者持锁，仅持有者本人可调用释放；永久接管生效后拒绝任何新的临时抢占。

### 与 `behaviors_v1`（`fsm.md`）的槽位控制契约

凡由 `behaviors_v1` 驱动的限次血量阈值触发、共享弹药耗尽切换与永久接管形态，均通过以下最小槽位接口与本规范对接：

- **绑定**：`bind.slot` 绑定宿主指定 `slot_id` 及其展开子槽；每个 `initial_state = "gated"` 槽位至多绑定 1 台负责授权的状态机；
- **同步授权事件 `slot_start_check`**：
  - 在 `gated` 槽处于 Idle 且满足基础冷却/目标条件准备起手时同步求值；
  - 默认结果为**拒绝**，仅当命中的转换显式执行 `authorize_slot_start`（且若伴随 `try_preempt` 则抢占成功）时方放行本次起手；
  - 若 `try_preempt` 失败，本次授权立即取消且不留下半提交锁状态；授权仅对当前这一次检查有效；起手后重新索敌若无合法目标则返回 Idle 并释放抢占锁；
  - 通过 `slot_start_check` 获得临时抢占授权的 `gated` 槽位，每次授权仅允许执行一个攻击回合（单次攻击产生的多枚弹道属于同一回合）；完成该回合后必须退出攻击状态并释放临时抢占锁，下一次起手须重新经过 `slot_start_check`；
  - 一次伤害跨越多条血量阈值时，由后续 `slot_start_check` 逐次兑现，不在 `life_changed` 回调中连发；
- **其他槽位事件**：`slot_blow_committed`（攻击判定点复查通过、计数递增时投递一次）、`slot_enter_idle`、`slot_cycle_completed`（`perform_count` 递增时投递，触发第一次弹药耗尽检查）、`slot_projectile_released`（实际生成弹道并扣减 `ammo_pool` 后投递）；此外在全部技能更新完毕、运动更新开始前，统一执行一次永久接管/弹药耗尽检查，使接管可在当步接管移动；
- **守卫**：`slot_has_target`、`slot_target_in_range`、`main_at_rest`、`can_preempt`、`ammo_remaining`、`life_ratio_cmp`；
- **动作**：`authorize_slot_start`、`try_preempt { kind: "transient" | "permanent" }`、`release_preemption`、`lock_slot { slot }`、`unlock_slot { slot }`、`set_motion_driver { slot }`、`set_body_enabled { enabled }`，以及带可选 `slot` 选择器的状态 `overlays`。

---

## 运行时身份与录制投影

为保证开战后无需重新分配技能装配表、维持稳定回放语义并与既有 MCFR 内容哈希保真对齐，区分三层槽位身份：

| 层次 | 职责与生命周期 |
| --- | --- |
| **声明槽位（`slot_id`）** | `units.<unit>.skill_slots` 宿主内唯一键，承载叠层补丁寻址、FSM 引用与时间轴稳定语义身份。 |
| **编译内核槽位** | 开战装配期定长展开，单场战斗内不动态创建新 `SkillSpec` 或热替换既有槽位的 `SkillSpec`。 |
| **MCFR 可见槽位（`runtime_slot: u16`）** | 录制输出 `LiveUnitState.skills` 与事件 `skill_slot` 编号。 |

各槽位初始状态、时钟与 MCFR 可见性矩阵：

| 槽位状态 | 开战注册 | 初始时钟与抽样 | MCFR `LiveUnitState.skills` |
| --- | --- | --- | --- |
| `active` | 是 | 初始化 | 正常输出 |
| `gated` | 是 | 初始化 | 正常输出 |
| `locked` | 是 | 初始化 | 输出 `Lock` 状态与完整静态数值快照 |
| EMP 禁用 | 是 | 按生命周期推进 | `enabled = null` |
| 传送中普通槽 | 是 | 初始化 | `enabled = null` |
| 传送中延迟槽（`deferred_on_travel && owner.travelling`） | 否 | 抵达激活时独立初始化 | 抵达前不出现；抵达后按 `order` 插入 |

确定性编号与跨帧映射规则：

1. **MCFR `runtime_slot` 分配顺序**：主槽全部子槽 → 按 `order` 升序排列的已解锁 `join_group` 子槽 → 按 `order` 升序排列的其余当前已注册已解锁副槽子槽。
2. **传送抵达前后的槽位编号解释**：传送期间单位所有可见槽均处于 `enabled = null` 且不产出任何攻击事件或技能跨度；抵达后延迟槽按 `order` 插入并激活，此后在整场战斗中该单位的 `runtime_slot` 编号表保持不变，不存在战斗活跃期间的编号漂移。
3. **时间轴元数据投影（`SkillSlotMeta`）**：每个抵达后有效运行时子槽导出 `slot`（`u16`）、`slot_id`、`subslot_index`（`u16`）、`skill_slug`、`skill_key`（派生语义键，主槽为 `"main"`，科技副槽默认取 `tech_key`，无科技副槽取 `slot_id`）、`role`、`tech_key`（可选）、`delivery_kind`、`melee`、`weapon_layout`、`fusillade`、`timing`、`weapon_indices`、`emp_immune`、`preemptive` 与 `preemptive_duration_ticks`（反导拦截继续保留独立轨道，不改写 `PreemptiveSpan` 永久接管语义）。

---

## 规范片段示例

以下给出三组内部自洽、无悬空技能引用的配对规范片段（使用参考包中性命名；配套科技与 FSM 状态机条目按 `technologies.json` 与 [`fsm.md`](fsm.md) 声明）。

### 示例 1：主炮、独立副炮与跨单位技能复用

`data/skills.json` 片段：

```json
{
  "skills": {
    "sniper_rifle": {
      "targeting": {
        "targets": { "ground": true, "air": true },
        "range": 140,
        "attack_half_angle": 20,
        "lock_target": true,
        "quick_switch_target": true
      },
      "cadence": {
        "timing": {
          "interval": 3,
          "interval_offset": 0.4,
          "initial_cooldown": 0,
          "prepare": 0.5,
          "attack_point": 0.1,
          "backswing": 0,
          "cooling": 0.2
        }
      },
      "delivery": {
        "type": "projectile",
        "count": 1,
        "release_interval": 0.2,
        "speed": 500,
        "target_offset_radius": 0,
        "evenly_allocate_targets": false,
        "extra_search_range": 0,
        "pre_flight_height": 0,
        "simulated_motion": false,
        "interceptible": false,
        "max_life": 0
      },
      "effects": {
        "on_hit": [
          {
            "type": "damage",
            "amount": { "kind": "flat", "value": 2000 },
            "projectile_strength": 3
          }
        ]
      }
    },
    "anti_air_pod": {
      "targeting": {
        "targets": { "ground": false, "air": true },
        "range": 100,
        "attack_half_angle": 180,
        "lock_target": true,
        "quick_switch_target": true
      },
      "cadence": {
        "timing": {
          "interval": 4,
          "interval_offset": 0.2,
          "initial_cooldown": 0,
          "prepare": 0.2,
          "attack_point": 0.1,
          "backswing": 0,
          "cooling": 0.2
        }
      },
      "delivery": {
        "type": "projectile",
        "count": 4,
        "release_interval": 0.1,
        "speed": 180,
        "target_offset_radius": 5,
        "evenly_allocate_targets": false,
        "extra_search_range": 0,
        "pre_flight_height": 40,
        "simulated_motion": false,
        "interceptible": true,
        "max_life": 40000
      },
      "impact": { "splash_radius": 5 },
      "effects": {
        "on_hit": [
          {
            "type": "damage",
            "amount": { "kind": "by_level", "values": [800, 1600, 2400] },
            "projectile_strength": 3
          }
        ]
      }
    }
  }
}
```

对应 `data/units.json` 宿主片段（`sniper` 与 `guardian` 共享 `anti_air_pod`）：

```json
{
  "units": {
    "sniper": {
      "skill_slots": {
        "main": {
          "order": 0,
          "role": "main",
          "skill": "sniper_rifle",
          "scheduling": { "kind": "primary" },
          "topology": { "layout": "single", "indices": [0], "per_skill": 1 }
        },
        "aa_pod": {
          "order": 10,
          "role": "extra",
          "skill": "anti_air_pod",
          "unlock": { "tech": "anti_air_module" },
          "scheduling": { "kind": "independent" },
          "topology": { "layout": "single", "indices": [1], "per_skill": 1 }
        }
      }
    }
  }
}
```

### 示例 2：分组主炮与并入主组（射程增量）

```json
{
  "skills": {
    "gunship_arc_bolt": {
      "targeting": {
        "targets": { "ground": true, "air": true },
        "range": 110,
        "attack_half_angle": 45,
        "lock_target": true,
        "quick_switch_target": true
      },
      "cadence": {
        "timing": {
          "interval": 4.2,
          "interval_offset": 0.2,
          "initial_cooldown": 0,
          "prepare": 0.4,
          "attack_point": 0.1,
          "backswing": 0,
          "cooling": 0.2
        }
      },
      "delivery": { "type": "instant" },
      "effects": {
        "on_hit": [
          { "type": "damage", "amount": { "kind": "flat", "value": 4500 } }
        ]
      }
    }
  },
  "units": {
    "gunship": {
      "skill_slots": {
        "main": {
          "order": 0,
          "role": "main",
          "skill": "gunship_arc_bolt",
          "scheduling": { "kind": "primary" },
          "topology": {
            "layout": "group",
            "indices": [0, 1, 2],
            "per_skill": 1,
            "fusillade": true,
            "allow_same_target": false,
            "fixed_to_body": true
          }
        },
        "fork_array": {
          "order": 10,
          "role": "extra",
          "skill": "gunship_arc_bolt",
          "unlock": { "tech": "fork_upgrade" },
          "scheduling": { "kind": "join_group", "target_slot": "main" },
          "topology": {
            "layout": "group",
            "indices": [3, 4],
            "per_skill": 1,
            "fusillade": true,
            "allow_same_target": false,
            "fixed_to_body": true
          },
          "overrides": { "range_offset": 10, "attack_half_angle": 180 },
          "policy": { "modifiers": "main" }
        }
      }
    }
  }
}
```

### 示例 3：共享弹药池、副手交替、FSM 限次触发与永久接管

```json
{
  "skills": {
    "guardian_cannon": {
      "targeting": {
        "targets": { "ground": true, "air": false },
        "range": 100,
        "attack_half_angle": 25,
        "lock_target": true,
        "quick_switch_target": true
      },
      "cadence": {
        "timing": {
          "interval": 2.4,
          "interval_offset": 0.2,
          "initial_cooldown": 0,
          "prepare": 0.3,
          "attack_point": 0.1,
          "backswing": 0,
          "cooling": 0.2
        }
      },
      "delivery": {
        "type": "projectile",
        "count": 1,
        "release_interval": 0,
        "speed": 450,
        "target_offset_radius": 0,
        "evenly_allocate_targets": false,
        "extra_search_range": 0,
        "pre_flight_height": 0,
        "simulated_motion": false,
        "interceptible": false,
        "max_life": 0
      },
      "effects": {
        "on_hit": [
          {
            "type": "damage",
            "amount": { "kind": "flat", "value": 2500 },
            "projectile_strength": 3
          }
        ]
      }
    },
    "guardian_side_cannon": {
      "targeting": {
        "targets": { "ground": true, "air": false },
        "range": 0,
        "attack_half_angle": 25,
        "lock_target": true,
        "quick_switch_target": true
      },
      "cadence": {
        "timing": {
          "interval": 2.4,
          "interval_offset": 0.2,
          "initial_cooldown": 0,
          "prepare": 0.3,
          "attack_point": 0.1,
          "backswing": 0,
          "cooling": 0.2
        }
      },
      "delivery": {
        "type": "projectile",
        "count": 1,
        "release_interval": 0,
        "speed": 450,
        "target_offset_radius": 0,
        "evenly_allocate_targets": false,
        "extra_search_range": 0,
        "pre_flight_height": 0,
        "simulated_motion": false,
        "interceptible": false,
        "max_life": 0
      },
      "effects": {
        "on_hit": [
          {
            "type": "damage",
            "amount": { "kind": "rate_of_main", "rate": 1 },
            "projectile_strength": 3
          }
        ]
      }
    },
    "guardian_overload_fist": {
      "targeting": {
        "targets": { "ground": true, "air": false },
        "range": 100,
        "attack_half_angle": 30,
        "lock_target": true,
        "quick_switch_target": false
      },
      "cadence": {
        "timing": {
          "interval": 1,
          "interval_offset": 0,
          "initial_cooldown": 0,
          "prepare": 0.5,
          "attack_point": 0.1,
          "backswing": 0.4,
          "cooling": 0.2
        }
      },
      "delivery": {
        "type": "projectile",
        "count": 1,
        "release_interval": 0.2,
        "speed": 200,
        "target_offset_radius": 0,
        "evenly_allocate_targets": false,
        "extra_search_range": 0,
        "pre_flight_height": 0,
        "simulated_motion": false,
        "interceptible": true,
        "max_life": 200000
      },
      "impact": { "splash_radius": 25 },
      "effects": {
        "on_hit": [
          {
            "type": "damage",
            "amount": { "kind": "by_level", "values": [12000, 24000, 36000] },
            "projectile_strength": 3
          }
        ]
      }
    },
    "guardian_melee_blade": {
      "targeting": {
        "targets": { "ground": true, "air": false },
        "range": 1,
        "attack_half_angle": 60,
        "lock_target": true,
        "quick_switch_target": false,
        "melee": true,
        "crosses_shields": true
      },
      "cadence": {
        "timing": {
          "interval": 1.6,
          "interval_offset": 0,
          "initial_cooldown": 0,
          "prepare": 0.2,
          "attack_point": 0.1,
          "backswing": 0.2,
          "cooling": 0.1
        }
      },
      "delivery": { "type": "instant" },
      "impact": { "splash_radius": 9 },
      "effects": {
        "on_hit": [
          { "type": "damage", "amount": { "kind": "rate_of_main", "rate": 1 } }
        ]
      }
    }
  },
  "units": {
    "guardian": {
      "ammo_pools": {
        "main_ammo": { "base": 13, "bonus_by_slot": { "side_arm": 13 } }
      },
      "skill_slots": {
        "main": {
          "order": 0,
          "role": "main",
          "skill": "guardian_cannon",
          "scheduling": { "kind": "primary" },
          "topology": { "layout": "single", "indices": [0], "per_skill": 1 },
          "policy": { "modifiers": "main", "emp": "immune", "ammo_pool": "main_ammo" }
        },
        "melee_blade": {
          "order": 10,
          "role": "extra",
          "skill": "guardian_melee_blade",
          "unlock": { "tech": "melee_mode" },
          "initial_state": "locked",
          "deferred_on_travel": true,
          "scheduling": { "kind": "fsm_controlled" },
          "topology": { "layout": "single", "indices": [0], "per_skill": 1 },
          "policy": { "modifiers": "main", "emp": "immune" }
        },
        "side_arm": {
          "order": 20,
          "role": "extra",
          "skill": "guardian_side_cannon",
          "unlock": { "tech": "dual_wield" },
          "scheduling": {
            "kind": "side_arm",
            "anchor_slot": "main",
            "search_range": 40,
            "fire_delay": 0.2
          },
          "topology": { "layout": "single", "indices": [2], "per_skill": 1 },
          "policy": {
            "modifiers": {
              "attributes": "main",
              "equipment": "main",
              "energy_tower": true,
              "skill_effects": "main_and_extra",
              "hit_callbacks": "corrected_main",
              "range_channel": "main",
              "invert_air": false
            },
            "range_source": { "kind": "main_plus_offset", "offset": 0 },
            "emp": "immune",
            "ammo_pool": "main_ammo"
          }
        },
        "overload_fist": {
          "order": 30,
          "role": "extra",
          "skill": "guardian_overload_fist",
          "unlock": { "tech": "overload_fist" },
          "initial_state": "gated",
          "scheduling": { "kind": "fsm_controlled" },
          "topology": { "layout": "single", "indices": [1, 4], "per_skill": 2 },
          "policy": { "modifiers": "extra", "emp": "disableable" }
        }
      }
    }
  }
}
```

---

## 规范形式

- `data/skills.json` 使用 UTF-8 无 BOM 编码与 `\n` 行尾，禁止重复 JSON 键；
- `skills` 映射键与每个宿主的 `skill_slots`、`ammo_pools` 映射键按字典升序稳定序列化；
- 数组保持语义顺序：`effects.on_cast/on_hit/on_kill`、`laser.damage_multipliers`、`damage.amount.values`、`sweep.hit_caps`（严格升序）、`topology.indices`、`topology.arcs` 与 `line.offsets`；在 RFC 7396 叠层合并中，数组按整体替换，不能按元素下标局部补丁；
- 数字规范化：仅接受有限十进制 JSON 数字，`-0.0` 规范化为 `0`，整值小数省略冗余 `.0`（如 `1` 而非 `1.0`），不输出科学计数法；
- **可选字段省略规则**：仅省略等于默认值且省略后可无损恢复的可选字段；**必填字段即使为空数组或空对象（如无物理炮口的 `indices: []` 或 `keeps_buffs: []`）仍须保留**；
- 区分两类摘要：本规范结构变更会改变 `ModPack` 内容指纹（`fingerprint`），而在保持战斗与投影语义一致的前提下，同等战斗的 MCFR 内容哈希须保持等价。

---

## 排除字段

- **运行时瞬态**：当前目标锁、冷却/装填倒计时、弹匣余弹、共享弹药余量、攻击计数、实时炮塔朝向、在空弹道、进行中的扫射与产兵线实时计数器归单场战斗内核；
- **底盘与经济数据**：单位生命、移速、碰撞半径、编队排布、研发费用与经验表归 [`unit.md`](unit.md) 与 `technologies.json`；
- **跨状态逻辑与事件脚本**：状态迁移、计时器回调、血量节点限次触发、永久接管与死亡爆炸编排归 [`fsm.md`](fsm.md)，本文件不接受脚本或任意表达式；
- **视觉与本地化资产**：名称、图标、模型骨骼挂点坐标、动画与特效预设归 [`assets/manifest.json`](pack.md#视觉与本地化资产清单assets)。

---

## 校验与拒绝条件

校验分三个阶段严格 fail-closed：

1. **叠层合并后静态校验**（整包编译阶段）：
   - **标识与旧字段**：非法/空 `skill_slug` / `slot_id` / `ammo_pool`、重复 JSON 键、悬空技能/科技/槽位/弹药池引用，以及任何残留旧内联字段（`attack`、`extra_weapons`、`main_skill`、`ConstructionRow.skill_id` 等）一律拒绝；
   - **槽位不变量**：可攻击单位 `role = "main"` 数量不为 `1`；防御建筑违反宿主白名单约束；同宿主内 `order` 重复；主槽非 `always` 解锁、非 `active` 初始态、非 `primary` 调度或声明 `deferred_on_travel = true`；副槽使用 `primary`；同一锚点绑定超过 `1` 个 `side_arm`；`anchor_slot`/`preempts` 指向非 `role = "main"` 槽位；槽位引用形成直接或间接环；`fsm_controlled` 或 `initial_state != "active"` 无匹配状态机绑定（`gated` 槽授权状态机数不为 `1`）；展开后总槽位号超过 `u16::MAX`；
   - **拓扑约束**：`indices` 内含重复炮口号；`indices` 为空时 `per_skill != 0` 或 `layout != "single"`；`single` 非空时 `per_skill != indices.len()`；`group`/`standalone` 的 `per_skill == 0` 或不能整除 `indices.len()`；`group` 缺失 `fusillade`/`allow_same_target`；`arcs` 长度不等于 `indices.len()`；`default_rotation_search = true` 但缺失 `arcs`；
   - **并入主组约束**：`join_group` 目标槽非 `role = "main"` 或非 `layout = "group"`、引用技能或 `per_skill`/`fusillade`/`allow_same_target` 与主槽不一致、显式声明与 `"main"` 冲突的 `policy.modifiers.hit_callbacks`、声明 `policy.range_source = main_plus_offset`，或在非 `join_group` 槽位声明 `overrides`；
   - **投射、几何与效果匹配白名单**：
     - 非 `gate_production` 出现双 `false` 目标域；
     - 非 `gate_production` 且非 `instant + on_cast.self_destruct` 出现 `timing.interval == 0`；
     - `projectile` 满足 `interceptible = true` 且 `max_life == 0`，或 `0 < target_offset_radius < 0.01`，或挂载于 `indices: []` 槽位；
     - `laser` 缺少 `on_hit.damage`，或 `damage_multipliers` 为空/含非正数；
     - `control_beam` 缺少 `on_hit.damage`，或 `warmup_attack_count == 0`；
     - `sweep` 挂载于 `role = "extra"` 槽位、`sweeps != 1`、`damage_interval <= 0` 或 `hit_caps` 半径未严格升序；
     - `impact.wave` 用于非 `instant` 投射或 `impact.splash_radius == 0`；
     - `cadence.gate = around_enemy_count` 未配 `transient_preemptive` 调度，或与 `gate_production` 组合；
     - `gate_production` 含非空 `effects.on_hit`、或与 `magazine`/`wave`/非 `transient_preemptive` 组合；
     - `on_hit` 超过 `1` 条 `damage`、超过 `1` 条直接 `apply_buff` 或超过 `1` 条 `spawn_terrain`；
     - `self_destruct` 出现超过 `1` 条、用于非 `instant`、`impact.splash_radius == 0`、`basis = "attack"` 时 `attack_base == 0`，或与任意 `effects.on_hit` 条目共存；
     - `spawn_terrain` 违反类型必填字段（`fire` 缺 `life_time`、`oil` 缺 `fire_life_time` 或 `buff`、`fog` 同时缺 `buff` 与 `attack_range_rate`），或省略 `radius` 且 `impact.splash_radius == 0`；
     - `rate_of_main` 用于主槽，或目标主槽未声明 `amount.kind = "flat"` 的主 `damage`；
     - 任意数值量化后溢出或退化为非法零值。
2. **对局装配期校验**（结合具体科技与装备组合）：
   - 未定义属性索引到达副槽、主技能火焰强化与燃烧副槽共存、同一单位同时激活多个冲突的自爆绑定、`policy.emp` 与科技 EMP 豁免声明矛盾，均按实体名 fail-closed 拒绝。
3. **战斗运行时不变量**：
   - 抢占锁非持有者释放、缺少必需 FSM 来源绑定或属性刷新失败时返回确定性错误，不静默降级。

---

## 待决问题

1. **自定义模组的独立燃烧地形开关**：当前契约默认保留单位级 `GroundFireRange`/`GroundFireLifeTime` 累加语义以完整覆盖多燃烧副武器单位；是否额外在 `spawn_terrain(fire)` 上提供可选 `stacking: "unit_sum" | "independent"` 字段以支持模组作者声明互不干扰的独立火海？
2. **跨单位通用虚拟槽位授予**：未来若允许装备或全局科技向任意单位动态授予无物理炮口技能（如通用光环或产兵技能），是在装备/科技侧新增 `grant_virtual_slot`，还是统一要求目标宿主在 `skill_slots` 中显式声明槽位？
