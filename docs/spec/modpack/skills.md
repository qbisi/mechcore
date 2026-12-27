# 技能槽位与统一效果规范（Skills & Effects）

## 范围

本契约定义 [`ModPack` v2](pack.md) 中两套相互配合的战斗声明 Schema：

1. **内联技能资产与槽位挂载（`skill_slots`）**：单位（`rules/entities/units/<unit>.json`）与防御建筑（`rules/entities/structures/<structure>.json`）通过 `skill_slots` 声明武器硬件拓扑、调度策略与内联 `skill` 投射管线；不再维护独立顶层 `skills.json` 分片。
2. **统一效果原语（`effects: Effect[]`）与共享结构**：单位科技、装备、专精、设施行动与设施升级共享同一套正交的 `Effect` 联合类型与 4 项共享结构（`UnitFilter`、`BuffSpec`、`TerrainSpec`、`ProductionSpec`），彻底取代旧版按内部类名切分的 `effect.kind` 结构。

与相邻契约的职责边界：

- [`pack.md`](pack.md)：定义 `ModPack` v2 目录树、通用十进制向零截断量化规则、叠层合并与内容指纹；
- [`unit.md`](unit.md)：定义单位、建筑与装置的底盘、编队、经济与宿主文件布局；
- [`fsm.md`](fsm.md)：定义 `behaviors_v2` 参数化状态机模板与单位私有状态机如何通过槽位接口与 `Effect::behavior` 对接；
- [`architecture.md`](../simulation/architecture.md)：定义单步阶段顺序、三通道属性求值、队伍随机流、抢占仲裁、伤害回调与死亡清理总顺序；
- [`mcfr.md`](../mcfr/mcfr.md) 与 [`timeline.md`](../engine/timeline.md)：定义技能槽位与效果在录制与前端时间轴中的投影口径。

---

## 完整字段形态

### 共享结构定义

以下 4 项共享结构在技能副作用、统一 `Effect[]`、战术技能（`powers.json`）、装置与行为参数间完全复用：

#### 1. `UnitFilter`（单位目标过滤器）

替代旧版数字 `mech_type` 编码，全部声明字段采用逻辑与（AND）语义；对象省略或为空时匹配全部单位：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `domain` | `"ground"` \| `"air"` | 按单位当前物理空间域筛选。 |
| `size` | `"small"` \| `"medium"` \| `"huge"` | 按单位体型分级筛选。 |
| `attack_kind` | `"melee"` \| `"ranged"` | 按主槽技能 `targeting.melee` 判定近战或远程。 |
| `units` | `string[]` | 显式匹配的单位 `slug` 列表。 |
| `non_unit` | `bool` | 为 `true` 时表示该效果作用于非单位全局通道（如战场护盾、哨戒导弹或传送时间），不向任何单位写入属性。 |

#### 2. `BuffSpec`（统一增益/减益定义）

统一技能附带增益、科技/装备触发增益、战场技能增益、装置增益与状态机自施增益，全部时间与倍率采用可读十进制，以 `slug` 标识增益身份（零数字 `id`）：

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `slug` | `string` | 必填 | 整包唯一增益语义标识（用于叠加去重、免疫匹配、易主保留与录制 `buff_id` 映射）。 |
| `duration` | 小数（秒） | 必填 | 持续时间，`>= 0`。 |
| `step_time` | 小数（秒） | `0` | 周期跳动间隔，`>= 0`；`0` 表示非周期。 |
| `divide` | `i32` | `0` | 增益分组编号。 |
| `additive` | `bool` | `false` | 是否允许同源叠加或延长持续时间。 |
| `debuff` | `bool` | `false` | 是否标记为减益（受无敌/净化规则影响）。 |
| `invincible` | `bool` | `false` | 是否免疫减益。 |
| `disable_technology` | `bool` | `false` | 是否施加科技禁用（EMP 压制）。 |
| `disable_recover` | `bool` | `false` | 是否禁止生命回复。 |
| `clear_on_emp` | `bool` | `false` | 宿主科技被禁用时是否清除该自施增益。 |
| `affects_structures` | `bool` | `false` | 是否允许作用于防御建筑。 |
| `affects_towers` | `bool` | `false` | 是否允许作用于基地能量塔。 |
| `exclude_units` | `string[]` | `[]` | 排除作用的单位 `slug` 列表。 |
| `damage_rate`、`amplify_damage_rate`、`max_life_rate`、`life_change_rate`、`current_life_rate` | 小数（倍率） | `0` | 伤害、易伤、最大生命、周期生命变化与一次性当前生命比例修正。 |
| `move_speed_rate`、`move_speed_value` | 小数（倍率 / 米/秒） | `0` | 移速比例与物理加值修正。 |
| `attack_range_value`、`attack_range_rate`、`extra_attack_range_rate` | 小数（米 / 倍率） | `0` | 主/副技能射程加值与比例修正。 |
| `stacking` | `{ enabled?, condition?, condition_param?, max_stacks?, reset_condition? }` | 省略 | 叠层配置：`condition` 取 `"periodic_step"` \| `"distance_moved"`，`reset_condition` 取 `"on_projectile_hit"`。 |
| `on_death_summon` | `{ unit: "self" \| string, inherit_level? }` | 省略 | 携带该增益的目标死亡时触发的衍生单位召唤。 |

#### 3. `TerrainSpec`（战场地形规格）

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `kind` | `"fire"` \| `"oil"` \| `"fog"` \| `"acid"` \| `"sandstorm"` | 地形种类。 |
| `radius` | 小数（米）或按等级数组 | 作用半径；技能 `spawn_terrain` 中省略时沿用 `impact.splash_radius`。 |
| `life_time` | 小数（秒）或按等级数组 | 持续时间（`fire` / `sandstorm` 等按秒存续地形）。 |
| `fire_life_time` | 小数（秒） | 油污被点燃后的燃烧时长（`oil`）。 |
| `rounds` | `u32` | 按回合存续地形的持续回合数（默认 `1`）。 |
| `attack_range_rate` | 小数（倍率） | 无内嵌 `buff` 的烟雾/沙雾射程修正倍率。 |
| `reduce_damage_from_remote` | 小数（倍率） | 沙雾对远程伤害的减免倍率。 |
| `buff` | `BuffSpec` | 地形光环附带的持续增益/减益。 |

#### 4. `ProductionSpec`（产兵与召唤规格）

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `unit` | `string` | 目标单位 `slug`。 |
| `level` | `"parent"` \| `u32` | 产出单位等级（继承宿主等级或固定正整数等级）。 |
| `max_batch`、`max_alive` | `u32` | 总批次数上限与最大同时存活数（`0` 表示无上限）。 |
| `per_time` | `u32` | 单批生成数量（`>= 1`）。 |
| `appear` | 枚举字符串 | 进场表现与延迟语义：`"immediate"` \| `"immediate_fx"` \| `"airdrop"` \| `"underground_strike"` \| `"underground_emerge"` \| `"transition"` \| `"produced"` \| `"emerge_from_owner"`。 |
| `start_time`、`interval`、`produce_time` | 小数（秒） | 初始延迟、批次间隔与单次生产现形时长（可选）。 |
| `frame` | `"none"` \| `"parent"` \| `"parent_body"` | 相对落点偏移坐标系（可选）。 |
| `offsets` | `{ x, z }[]` | 相对宿主的右向/前向偏移列表（米）。 |
| `inherit_technology` | `bool` | 是否继承己方科技（可选，默认 `false`）。 |
| `unit_life_rate`、`unit_damage_rate`、`unit_attack_range_add` | 小数 | 赋予衍生单位的常驻属性修正（可选）。 |
| `intensify_mode`、`max_create_count`、`summon_time` | 选项 | 特殊产出强化模式、总产出上限及破土召唤时机（可选）。 |

---

### 内联技能资产（`SkillSpec`）与槽位挂载（`skill_slots`）

单位与防御建筑在自身 JSON 中通过 `skill_slots` 对象挂载全部技能槽。`skill_slots` 必须为 JSON 对象（禁止数组），键为宿主内唯一 `slot_id`。

#### `SkillSlotSpec` 字段

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `order` | `i32` | 必填 | 同宿主内全序键（不得重复），决定单步更新分段、初始间隔抽样顺序与同阶段抢占决胜顺序。 |
| `role` | `"main"` \| `"extra"` | 必填 | 槽位角色。单位有且仅有 1 个 `main` 槽；防御建筑至多 1 个 `main` 槽且无 `extra` 槽。 |
| `unlock` | `"always"` \| `{ "tech": "<tech_slug>" }` | `"always"` | 装配条件；`role = "main"` 省略并固定为 `"always"`。 |
| `initial_state` | `"active"` \| `"gated"` \| `"locked"` | `"active"` | 开战初始状态（`main` 槽固定为 `"active"`）。 |
| `deferred_on_travel` | `bool` | `false` | 仅对 `extra` 槽在宿主传送/行进期间延迟注册。 |
| `scheduling` | `SlotScheduling` | 必填 | 跨槽宏观调度策略：`primary`、`independent`、`join_group { target_slot }`、`side_arm { anchor_slot, search_range, fire_delay }`、`transient_preemptive { preempts }`、`fsm_controlled`。 |
| `topology` | `WeaponTopology` | 必填 | 炮口挂点硬件拓扑：`layout`（`single` \| `group` \| `standalone`）、`indices`、`per_skill`、`fusillade`、`allow_same_target`、`mount`（`default` \| `mech` \| `mech_body`）、`rotation_speed`、`fixed_to_body`、`arcs`、`default_rotation_search`。 |
| `overrides` | `SlotOverrides` | 省略 | 仅用于 `join_group`：`range_offset`（米）与 `attack_half_angle`（度）。 |
| `policy` | `SlotPolicy` | 见下 | 属性修正路由 `modifiers`（`"main"` \| `"extra"` \| `"isolated"` 或显式对象）、`range_source`（`own` \| `main_plus_offset`）与 `emp`（`"disableable"` \| `"immune"`）。 |
| `skill` | `SkillSpec` | 非 `join_group` 必填 | **内联技能资产对象**。当 `scheduling.kind == "join_group"` 时**必须省略**，编译期直接继承 `target_slot` 的 `skill` 定义；禁止在 `join_group` 槽位重复声明 `skill`。 |

#### `SkillSpec` 五大正交块

1. **`targeting`**：`targets: { ground, air }`、`min_range`（默认 `0`）、`range`、`attack_half_angle`、`lock_target`、`quick_switch_target`、`melee`（默认 `false`）、`crosses_shields`（默认 `false`）、`extra_shield_range`（默认 `0`）。
2. **`cadence`**：`timing: { interval, interval_offset, initial_cooldown, prepare, attack_point, backswing, cooling }`、可选 `magazine: { capacity, reload }`、可选 `gate: { type: "around_enemy_count", select_radius, target_count }`。
3. **`delivery`**（标记联合 `type`）：
   - `projectile`：`count`、`release_interval`、`speed`、`target_offset_radius`、`evenly_allocate_targets`、`extra_search_range`、`pre_flight_height`、`simulated_motion`、`interceptible`、`max_life`。
   - `instant`：瞬发结算，配合 `impact` 与可选 `wave`。
   - `laser`：`damage_multipliers`（非空正有限 `f64` 数组，首跳为下标 `0`，离开攻击态重置；录制快照读取第 `0` 阶）。
   - `control_beam`：`warmup_attack_count`、`warmup_damage_multiplier`、`keeps_buffs: string[]`（易主后保留的增益 `slug` 列表，零数字 ID）。
   - `sweep`（仅 `main` 槽）：`perpendicular`、`length`、`width`、`sweeps`、`damage_times`、`damage_interval`、`damage_delay`、`hit_caps: { radius, hits }[]`。
   - `gate_production`：`line: { unit, level, max_batch, max_alive, per_time, interval, appear, frame, offsets }`（不再携带数字 `source_id`，由所属科技/槽位编译期解析）。
4. **`impact`**（可选）：`origin`（`"target"` \| `"self"`）、`splash_radius`（默认 `0`）、`windup_interrupt`（`"target_and_angle"` \| `"uninterruptible"`）、`retained_reaches_stealth`（默认 `false`）、`shield_blocks_center`（默认 `true`）、可选 `wave: { interval, step_radius }`。
5. **`effects`**（可选，`on_cast` / `on_hit` / `on_kill` 三个有序数组）：
   - `damage`（`on_hit` 至多 1 条）：`amount`（`flat` \| `by_level` \| `rate_of_main`）、可选 `shield_override`、`ignites_oil`、`projectile_strength`。
   - `apply_buff`（`on_cast` / `on_hit` / `on_kill`）：`{ "type": "apply_buff", "buff": BuffSpec }`。
   - `spawn_terrain`（`on_cast` / `on_hit` / `on_kill`）：`{ "type": "spawn_terrain", ...TerrainSpec }`。
   - `self_destruct`（仅 `on_cast` + `instant` + 空 `on_hit`）：`explosion: { attack_base, amount, friendly_fire, dead_fire? }`。

#### 防御建筑宿主约束

防御建筑的 `skill_slots` 至多声明 1 个 `role = "main"` 槽位，须满足：`unlock = "always"`、`initial_state = "active"`、`deferred_on_travel = false`、`scheduling.kind = "primary"`、`topology.layout ∈ {"single", "standalone"}` 且 `indices.len() == 1 && per_skill == 1`、`delivery.type == "projectile"` 且单发无散布无起飞高度、节拍前后摇均为 `0`，不含 `wave` / `self_destruct` / `gate_production`。

---

### 统一效果原语（`effects`）

单位科技、装备、专精、设施行动与设施升级均通过有序数组 `effects: Effect[]` 组合声明战斗与部署规则。任意 `Effect` 可选携带 `condition`（如 `{ "kind": "unit_squad_count_le", "max_squads": 1 }`）与 `skill_scope`（`"main"` \| `"all_skills"` \| `"extra"`）。

| `type` | 核心字段与语义 |
| --- | --- |
| `stat_modifiers` | 纯数值属性修正（支持单值或按 Lv1..Lv9 索引的数组）；可选 `scope: "self" \| "other_allies"`（搭配 `exclude_equipment` 实现友军光环排除）与 `skill_scope`。允许字段：<br>- 单位通道：`max_life_rate`、`move_speed_add`（米/秒）、`armor_add`（固定减伤）、`exp_rate`；<br>- 技能通道：`damage_rate`、`damage_reduce_rate_base`、`damage_per_kill_rate`、`attack_range_add`（米）、`attack_range_rate`、`min_attack_range_add`（米）、`attack_interval_add`（秒）、`attack_interval_rate`、`splash_range_add`（米）、`projectile_count_add`、`projectile_release_interval_add`（秒）、`projectile_scatter_radius_add`（米）、`projectile_speed_add`（米/秒）、`projectile_life_rate`、`inverse_lock_target`（布尔）；<br>- 全局战术通道（专精）：`shield_energy_rate`、`mine_damage_rate`、`flank_travel_time_rate`。 |
| `targeting_rule` | 索敌与空地域规则：`invert_air_attack?`、`keep_air_attack?`、`air_score_offset?`、`ground_score_offset?`、`air_damage_rate?`、`ground_damage_rate?`、`priority?: "highest_current_life"`、`skill_scope?`。 |
| `buff_trigger` | 增益触发器：`trigger`（`"on_hit"` \| `"cycle"` \| `"around"` \| `"on_be_hit"` \| `"on_damaged"`）、`targets?`（`"self"` \| `"other_allies"` \| `"ally_squads"` \| `"enemies"` 数组）、`probability?`（默认 `1`）、`cycle?`（`range`、`delay`、`interval`、`domain`、`attack_kind`、`include_target_radius`）、`buff: BuffSpec`、可选 `hit_terrain: TerrainSpec`。 |
| `buff_immunity` | 增益与控制免疫：`permanent?`、`ignored_buffs?: string[]`（增益 slug）、`ignored_effect_kinds?: ("move_speed_rate")[]`、`ignore_control_beam?`。 |
| `personal_shield` | 单体吸收一击的个人能量盾：`life_rate`（默认 `1`）。 |
| `carried_shield` | 单位携带的空间穹顶护盾：`energy`（单值或等级数组）、`radius`（米，单值或等级数组）、可选 `recover_time`（护盾耗尽后的再生秒数）。 |
| `production` | 衍生单位产出与召唤：`trigger: "periodic" \| "on_emerge"` 时携带 `spec: ProductionSpec`；`trigger: "on_death"` 时携带 `{ unit, count, level }`。 |
| `intercept_missile` | 单位挂载反导拦截：`attack`、`range_min`、`range_max`、`prepare_time`、`interval`、`cooling_time`、`rise_interval`、`decline`、`lower_limit`、`rise`、`probability`、`weapon_count`、`preemptive`。 |
| `combat_modifier` | 战斗命中/结算钩子（由 `kind` 区分闭合子集）：<br>- `lifesteal`（`multiplier`、`skill_scope`）；<br>- `execute`（`threshold`、`ignores_shield`）；<br>- `percent_target_life`（`rate`、`skill_scope`）；<br>- `chain_hit`（`count`、`damage_rate`、`delay`、`select_range`、`preferred_range`、`skill_scope`）；<br>- `secondary_splash`（`damage`、`radius`、`hits_main_target`、`buffed`、`disables_technology`、`buff?`）；<br>- `hit_terrain`（`terrain: TerrainSpec`）；<br>- `control_heal`（`recovery_rate`、`skill_scope`）；<br>- `sweep_override`（`slot`、`width_delta`、`length_delta`、`perpendicular`、`reverse`、`fixed_direction`）；<br>- `rvo_formation`（`move_radius`、`near_target_threshold`）。 |
| `linked_group` | 编队/单位链接组：`purpose: "damage_sharing" \| "damage_scaling"`、`share_distance`（米，单值或等级数组）、可选 `damage_rate`、`max_count`、`skill_scope`。 |
| `rebirth` | 战死重生：`unit`、`unit_count`、`count`、`cost_time`（秒）、`rebirthing_time`（秒）、可选 `follow` 跟随重组参数（全部采用十进制米/秒/倍率）。 |
| `deployment_trait` | 部署与全局特性：`trait: "free_redeploy" \| "important_unit"`。 |
| `behavior` | 绑定参数化 `behaviors_v2` 模板：`template`（指向 `rules/behaviors/<template>.json`）、可选 `priority: "tech" \| "equipment"`、`invert_air_targeting?`、`skill_scope?`、`params`（键值十进制/字符串/布尔/数组或内嵌 `TerrainSpec` 参数对象）。 |

---

## 命中结算与槽位修正契约

### 单次命中确定性管线

单个 `SkillSpec` 的 `effects.on_hit` 至多声明 1 条 `damage`、1 条直接 `apply_buff`、1 条 `spawn_terrain`。单次命中（或扩散波单圈、扫射单段）按不可重排顺序结算：

1. **解析命中中心**：存在有效阻挡能量护盾且 `shield_blocks_center == true` → 盾交点；否则 `origin == "self"` → 施法者位置（扩散波使用冻结波心）；否则 → 目标/落点位置。
2. **单体被护盾吸收分支**（`splash_radius == 0` 且命中能量护盾）：护盾扣除 `shield_override` 或常规伤害 → 分发空目标命中回调与二次伤害 → 跳过直接 `apply_buff` → 执行 `spawn_terrain`（若声明）。
3. **普通与范围命中分支**：按确定性空间检索顺序筛选目标（排除 `Hide`）→ 先结算阻挡盾并过滤受盾保护目标 → 逐目标结算 `damage`（零伤害不短路，仍记入 `struck.targets`；`ignites_oil` 点燃范围内油污）→ 按注册顺序分发命中回调与二次伤害 → 按 `struck.targets` 写入直接 `apply_buff` → 在命中中心执行一次 `spawn_terrain` → 对归属击杀执行 `on_kill` → 步尾统一死亡清理。

### 射程组合与槽位修正路由

设主槽有效射程为 `R`：

- `role = "main"` 单槽 / `standalone` / `group` 核心槽使用 `targeting.range`；`group` 原生非核心子槽使用 `R + 10 m`；
- `join_group` 并入子槽使用 `R + overrides.range_offset`（省略默认 `+0 m`，替代 `+10 m` 不叠加），且默认 `policy.modifiers = "main"`、`hit_callbacks` 固定为 `"main"`；
- 其他 `extra` 槽位按 `policy.range_source` 取 `targeting.range` 或 `R + offset`，默认 `policy.modifiers = "extra"`、`policy.emp = "disableable"`（主槽默认 `"immune"`）。

### 十进制字段量化矩阵

所有 JSON 数字按 IEEE-754 `f64` 解析，严格拒绝 `NaN`、无穷大与越界值，禁止写入原始 Q32.32 大整数：

| 字段类别 | 覆盖字段 | 量化规则 |
| --- | --- | --- |
| 技能通用空间（米） | `targeting.{range, min_range, extra_shield_range}`、`impact.{splash_radius, wave.step_radius}`、`cadence.gate.select_radius`、`scheduling.side_arm.search_range`、`delivery.projectile.{speed, extra_search_range, pre_flight_height}`、`delivery.gate_production.line.offsets.*`、`overrides.range_offset`、`policy.range_source.offset`、`BuffSpec.{attack_range_value, move_speed_value}` | 量化至 `1 mm` 整数格（`round(v * 1000)`）；`target_offset_radius` 非零时按 `1 cm` 格量化。 |
| 技能通用时间（秒） | `cadence.timing.*`、`cadence.magazine.reload`、`delivery.projectile.release_interval`、`impact.wave.interval`、`side_arm.fire_delay`、`gate_production.line.{interval, appear}`、技能内 `BuffSpec.{duration, step_time}`、`TerrainSpec.{life_time, fire_life_time}` | 量化至 `0.0005 s` 整数格 → Q32.32 秒 → 除以内核步长 `LOGIC_DELTA_RAW` 取整步。 |
| 扫射参数 | `sweep.{damage_interval, damage_delay, hit_caps[].radius}` | 向零截断 `trunc(v * 2^32)`。 |
| 角度（度） | `targeting.attack_half_angle`、`topology.{rotation_speed, arcs.*}`、`overrides.attack_half_angle` | 量化至 `0.001°` 毫度整数格。 |
| 通用 `Effect[]` 与 `BuffSpec` 数值 | `stat_modifiers`（除整数 `armor_add`/`move_speed_add`/`min_attack_range_add`/`projectile_count_add`）、`targeting_rule` 倍率、`buff_trigger` 概率与周期、`combat_modifier` 半径与倍率、`intercept_missile`、`production` 偏移与间隔、`rebirth.follow`、`BuffSpec` 各 `*_rate` | 向零截断 `trunc(v * 2^32)`。 |
| 主槽比例与预热倍率 | `damage.amount.rate_of_main.rate`、`control_beam.warmup_damage_multiplier`、`self_destruct.explosion.amount.multiplier` | 最近取整 `round(v * 2^32)`（半值远离零）。 |
| 激光递增倍率 | `delivery.laser.damage_multipliers[]`（含搭配 `rate_of_main` 时的原始浮点 `rate`） | 保留 IEEE-754 `f64`，按 `(base_lv as f64 * rate * multiplier).trunc() as i64` 截断后再进入属性修正管线。 |

---

## 调度、抢占与录制投影

- **初始时钟与随机流顺序**：开战注册槽位按 `order < main.order` 副槽升序 → 主槽及分组成员 → `order > main.order` 副槽升序完成初始间隔抽样（`interval_offset == 0` 不消费随机流）；详细步序见 [`architecture.md`](../simulation/architecture.md#单帧推进序与随机流契约)。
- **主槽静止窗口（`main_at_rest`）与唯一抢占锁**：同一单位维护唯一主槽抢占锁（`transient` / `permanent`），`transient_preemptive`、`fsm_controlled` 与反导拦截统一通过该锁仲裁；永久接管生效后拒绝新的临时抢占。
- **MCFR `runtime_slot` 分配顺序**：主槽全部子槽 → 按 `order` 升序排列的已解锁 `join_group` 子槽 → 按 `order` 升序排列的其余当前已注册副槽子槽；时间轴通过 `(unit_slug, slot_id, subslot_index)` 暴露稳定语义键。

---

## 规范形式

- `skill_slots` 必须为 JSON 对象，`join_group` 槽位必须省略 `skill` 字段；
- `effects` 数组保持声明顺序，`stat_modifiers` 中单值与等级数组均禁止出现冗余全零条目；
- 所有可选标志为 `false`、可选数值为 `0` 时省略，所有跨实体引用使用规范 `slug`。

---

## 排除字段

- **独立 `skills.json` 分片与旧式内联攻击块**：禁止顶层 `skills.json` 或旧式 `attack` / `extra_weapons` / `main_skill` 字段；
- **内部类名与数字编码**：禁止 `effect.kind` 旧类名、数字 `mech_type`、数字 `buff.id` 与数字 `source_id`；
- **视觉与多语言内容**：音效、VFX 预设、骨骼坐标与文案归 [`assets/manifest.json`](pack.md#视觉与本地化资产清单assets)。

---

## 待决问题

无。
