# 实体配置规范（Units / Structures / Contraptions）

## 范围

本契约定义 [`ModPack` v2](pack.md) 中 `rules/entities/` 下三类可参战实体目录的静态规则 Schema：

- `rules/entities/units/<unit>.yaml`：所有可部署与衍生单位（Units）的底盘、编队、避障、经济、经验、核心分值、内联技能槽（`skill_slots`）、单位科技（`technologies`）与单位改型（`variants`）；
- `rules/entities/structures/<structure>.yaml`：基地能量塔（`kind: "tower"`）与可部署防御建筑（`kind: "fortification"`）；
- `rules/entities/contraptions/<contraption>.yaml`：战场装置（护盾发生器 `shield`、哨戒导弹 `missile`、反导拦截器 `interceptor`）。

本契约刻意不定义：

- 技能投射管线、槽位装配细节与统一效果原语 `Effect[]`（见 [`skills.md`](skills.md)）；
- 声明式行为扩展的契约定位与准入边界（见 [`fsm.md`](fsm.md)）；
- 仿真单帧推进序、三通道属性合成公式与确定性算法（见 [`architecture.md`](../simulation/architecture.md#数据层)）；
- 展示名称、多语言文案与视觉模型配置（见 [`pack.md`](pack.md#视觉与本地化资产清单assets)）。

---

## 完整字段形态

### 单位单文件 `rules/entities/units/<unit>.yaml`

每个单位独立为一个受限 YAML 1.2 文件，文件名 `<unit>` 即其整包唯一规范 `slug`（满足 `^[a-z][a-z0-9_]{0,63}$` 且禁止 `true`/`false`/`null`）；顶层采用严格校验（`deny_unknown_fields`）。

```yaml
deployable: true
max_level: 9
formation:
  members: 1
  slot_size: 20
  footprint: {width: 20, depth: 20}
domain: ground
size: medium
max_life: 1500
collision_radius: 8
move_speed: 8
rotate_speed: 70
has_body: true
rvo: {outer_radius: 8, inner_radius: 4, size: l, collider_priority: 6, priority: 0.006}
price: {supply: 100}
experience:
  upgrade_exp: [650, 1400, 2200, 3000, 3800, 4600, 5400, 6200]
  loot_exp: [100, 200, 300, 400, 500, 600, 700, 800, 900]
core_score: 100
main_weapon:
  targets: both
  range: 140
  attack_half_angle: 20
  timing:
    interval: 3.0
    interval_offset: 0.4
    prepare: 0.5
    attack_point: 0.1
    cooling: 0.2
  delivery: {type: projectile, release_interval: 0.2, speed: 500}
  damage: 2000
technologies:
  long_barrel:
    supply: 200
    effects:
      - {type: stat_modifiers, attack_range_add: 40}
  anti_air_pod:
    supply: 250
    weapon:
      mounts: [1]
      targets: air
      range: 160
      attack_half_angle: 360
      timing: {interval: 1.0}
      delivery: {type: projectile, speed: 300}
      damage: 200
```

#### 单位底盘、经济与挂载字段

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `deployable` | `bool` | 必填 | 是否为布局/奖励可直接部署的基础单位（独立于是否可在商店购买）；`false` 表示仅能由产兵或召唤衍生的单位。 |
| `wears_equipment` | `bool` | 可选（默认 `true`） | 本单位编队是否允许穿戴装备（独立于是否具有商店售价 `price`；值为 `true` 时省略）。 |
| `max_level` | `u32` | 推荐显式声明（`1..=2147483647`） | 本单位允许达到的最高等级；缺省时由 `experience.upgrade_exp.len() + 1` 推导。作为布局单位等级校验（`1..=max_level`）、商店购买与增援卡放置边界、对局升级/训练上限、运行时经验条/击杀掉落边界与固定等级产兵上限（`level == 1` 或 `< max_level`）的单一真值来源。 |
| `research_limit` | `u32` | 可选 | 本单位同时可研究的科技上限；省略时回退至 `rules/world.yaml` 的 `default_research_limit`。 |
| `formation` | `{ members, slot_size, footprint }` | 必填 | 编队成员数 `members`（须 `> 0`）、单成员网格槽位尺寸 `slot_size`（米）与编队占地 `footprint`（须有限；`deployable: true` 时须为正整米，同时作为部署格占地）。 |
| `domain` | `"ground"` \| `"air"` | 必填 | 单位基础空间域。 |
| `size` | `"small"` \| `"medium"` \| `"huge"` | 必填 | 单位体型分级，供 `UnitFilter` 匹配与巨型单位绕塔路径判定使用。 |
| `max_life` | `i64` | 必填 | 未经修正的 1 级单成员最大生命值。 |
| `collision_radius` | 小数（米） | 必填 | 移动、射程判定与受击检测使用的碰撞半径（有限）。 |
| `move_speed` | 小数（米/秒） | 必填 | 基础移动速度（有限）。 |
| `rotate_speed` | 小数（度/秒） | 必填 | 单位底盘转向速度（有限）。 |
| `has_body` | `bool` | 必填 | 是否具备独立炮塔/车身分离结构。 |
| `free_move` | `bool` | 可选（默认 `false`） | 移动时是否可无视当前朝向直接以全速行进。 |
| `mech_search` | `bool` | 可选（默认 `false`） | 单位自身是否运行独立索敌（移动跟随该索敌且不由技能槽改写）；与 `locomotion` 及非 `single` 主槽联用时要求主槽 `range - 1.0 > min_range`。 |
| `locomotion` | `UnitLocomotionSpec` | 可选 | 单位固有特殊过渡运动能力（详见下方 [特殊过渡运动配置](#特殊过渡运动配置locomotion)）。 |
| `rvo` | `{ outer_radius, inner_radius, size, collider_priority, priority }` | 必填 | 局部避障（RVO）内外半径（米）、体型档（`xs`/`s`/`m`/`l`/`xl`/`xxl`）、碰撞优先级与避让权重。 |
| `price` | `{ supply, upgrade_supply?, unlock_supply? }` | 可购买单位必填 | 商店购买、升级与解锁的基础补给费用（`upgrade_supply` 省略时由标准模式按 `supply / 2` 解释，`unlock_supply` 默认 `0`）；奖励专属无售价单位可省略。 |
| `experience` | `{ upgrade_exp: i64[], loot_exp: i64[] }` | 必填 | 按等级升序排列的升级经验表与击杀掉落经验表，**二者均不得为空**；在 `1..=max_level` 范围内按 `level - 1` 查表并钳制于末项（击杀 `loot_exp` 先将动态等级钳制至 `1..=max_level` 再钳制于末项，以兼容 `"parent"` 继承召唤物）。 |
| `core_score` | `i32` \| `i32[]` | 必填 | 战后单名存活成员的核心伤害分值（单值表示全等级一致，或按等级升序排列的非空数组，超出末项按末项钳制）。 |
| `main_weapon` | `AuthorWeaponSpec` | 主武器推荐声明 | 展开为固定槽位 `"main"`（`primary`、`order = 0`，默认 `mounts = [0]`，允许显式 `[]`），不得与 `skill_slots.main` 重复定义。详见 [`skills.md`](skills.md)。 |
| `skill_slots` | `Map<slot_id, AuthorWeaponSpec>` | 可选 | 常驻副武器、异名槽或单科技多槽的显式挂载映射；若省略 `main_weapon` 则须包含 `"main"` 主槽。详见 [`skills.md`](skills.md)。 |
| `technologies` | `Map<tech_slug, TechSpec>` | 可选 | 本单位可研发的科技表，每条声明 `supply: i32`、可选 `emp_immune: bool`（默认 `false`）、可选 `deferred: bool`（默认 `false`；为 `true` 时保留元规则经济与名称元数据，并要求仿真器在战斗编译阶段 fail-closed 拒绝该条目）、可选 `init_order`（`"cloak"` \| `"domain_transition"` \| `"terrain_clear"` \| `"extra_weapon"`）、可选 `effects: Effect[]`（默认 `[]`）及可选内联副武器 `weapon`（默认绑定同名槽与本科技解锁，见 [`skills.md`](skills.md)）。 |
| `variants` | `Map<variant_slug, VariantSpec>` | 可选 | 本单位专属改型表，与 `technologies` 为独立局部命名空间（允许同名共存，单位外以 `<unit>.<variant>` 引用，不占研发上限或 `tech_loadout`）；每条声明可选 `supply: i32`（非负，显式 `0` 有效）、可选 `emp_immune: bool`（**默认 `true`**，可显式设 `false` 接受 EMP）、可选 `deferred: bool`（默认 `false`）、可选 `economy`（自动限定所属单位，禁止 `economy.units` 声明矛盾归属）、可选 `filter`（自动附加所属单位条件，保留其他筛选并拒绝 `non_unit: true` 或矛盾 `filter.units`）、可选 `effects: Effect[]` 及可选内联副武器 `weapon`（绑定 `unlock: { "variant": "<variant_slug>" }`，见 [`skills.md`](skills.md)）。 |

#### 特殊过渡运动配置（`locomotion`）

`locomotion` 支持两种严格互斥的声明形态（时间参数须落在 `0.0005 s` 网格、距离参数须落在 `0.001 m` 网格，包校验期与仿真编译期采用同一 fail-closed 边界；禁止混写模板键与内联状态机键）：

1. **运动状态机模板引用（`{ "template": "<slug>", "params": { ... } }`）**：引用 `rules/behaviors/<slug>.fsm` 中以 `movement` 开头 的类型化运动状态机模板，在包/目录编译期按 `params` 强类型校验并编译为 `CompiledMovementMachine` IR（零运行时模板查找，详见 [`fsm.md`](fsm.md)）。
2. **仅规范 JSON 和内存支持的内联声明式运动状态机（`{ "initial": ..., "states": ..., "transitions": ..., ... }`）**：与 `"kind": "movement"` 模板共享同一状态机 AST（不含 `kind` / `params`，禁止参数槽引用）：
   - **显式状态表 `states`**（非空且上限 64 态，对外导出状态总数上限 64，导出事件与公开动作各上限 255）：`initial` 必须为 `phase: "resting"`，`resting` 态禁止声明 `overlays`；每态声明 `phase`（`"resting"` 默认 \| `"transitioning"` \| `"active"`）、可选对外暴露状态名 `export_states[]`（供技能 FSM 通过 `in_state` 查询）、可逆叠加层 `overlays[]`（`lock_agent` 与 `suspend_skills` 仅限 `transitioning`、`suppress_main_attack` 仅限 `active`、`rvo_channel`（`subterranean` / `ground` / `air` / `isolated`）与 `visibility`（`hide` / `disappear` / `stealth`）可用于 `transitioning` / `active`）以及入态动作 `on_enter[]`（`start_timer { duration, milestone? }` 仅限 `transitioning` 且每态至多 1 条，须 `duration > 0`、`0 <= milestone <= duration`；`emit_event { event }`）；离态、死亡、取消或战终自动撤除叠加层；
   - **显式迁移表 `transitions`**：确定性 `(from, on) -> to` 边，触发器闭合为 `enter_moving`（每个 `resting` 态必填，经可选定时态最终落至 `active`）、`leave_moving`（每个 `active` 态必填，经可选定时态最终落至 `resting`）、`idle_to_attack`（须为 `resting` 态自迁移、`mode: "pass_through"` 且不含 `actions`）、`timer_milestone`（须指向不同的无 `start_timer`、无入态 `emit_event` 的 `transitioning` 态，且与源态共享同一 `timer_complete` 目标；禁止 `emit_event`）、`timer_complete`（所有 `transitioning` 态必填）、`death`（仅限 `transitioning` 且目标须为 `initial`）、`fight_exit`（仅限 `active`、目标须为 `initial` 且禁止 `emit_event`），支持 `actions[]`（`emit_event` 与仅限 `fight_exit` 的 `keep_agent_locked`）；既支持对称进出定时过渡，也支持无退场硬直等非对称拓扑；
   - **公开受控动作 `exposed_actions`**：显式声明对外暴露的动作名、操作（`scale_active_timer`）与允许调用窗口 `allowed_on_event`（须严格绑定在 `start_timer` 之后派发的入态事件上）；
   - **到达与战斗集成（可选 `arrival` / `combat`）**：`arrival.{exit_range, check_lock_under_waypoint}`（`exit_range > 0` 且须严格大于正的主技能 `min_range`；`check_lock_under_waypoint: true` 须同时声明 `exit_range`）与 `combat.{idle_touch_radius_multiplier, reaches_hidden_non_stealth, waypoint_immediate_research, defer_fight_end_drain}`（`idle_touch_radius_multiplier` 默认 `2`、取值 `2..=100`；`defer_fight_end_drain: true` 要求至少一个状态声明 `rvo_channel` 叠加层）。

#### 编队成员网格排布规则

编队行列数由 `formation.{members, slot_size, footprint}` 推导：列数为 `footprint.width / slot_size`，行数为容纳全部成员所需的行数。旋转编队时不在转置宽深上重切列数，而是在宽深互换的占地矩形上交换行列计数排布（旋转后的行数为未旋转时的列数），并对两种排布应用相同的单成员抖动偏移。网格与抖动先在 `+z` 局部朝向生成，再随编队部署朝向整体旋转：蓝方主战区不旋转，红方旋转 `180°`，左侧翼朝向 `+x`，右侧翼朝向 `-x`。抖动常量、成员随机数流、更新顺序与录制编号分配属于内核契约，见 [`architecture.md`](../simulation/architecture.md) 与 [`mcfr.md`](../mcfr/mcfr.md#身份编号与平局规则)。

---

### 建筑单文件 `rules/entities/structures/<structure>.yaml`

建筑以 `kind` 区分两类形态：

#### 1. 基地能量塔（`kind: "tower"`）

由每张物理地图 `rules/maps/<map>.yaml` 的 `structures.<instance_id>`（按 `type` 引用，经 `structure_order` 显式确定注册顺序）实例化；支持通过 `rules/entities/structures/templates/<tpl>.yaml` 单层继承共享基础属性、强化曲线与倒塔效果，并在具体建筑文件中独立覆写与托管 `actions` / `upgrades`：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `template` | `string`（仅展开前） | 可选：引用同类别 `rules/entities/structures/templates/<tpl>.yaml`。 |
| `kind` | `"tower"` | 固定标记。 |
| `footprint` | `{ width, depth }` | 占地尺寸（正整米）。 |
| `max_life` | `i64` | 0 级基础生命值（须 `> 0`，每座塔按自身 `levels` 累加 `life_add`）。 |
| `exp` | `i64` | 被摧毁时提供的经验值（`>= 0`）。 |
| `radius` | 小数（米） | 碰撞与受击半径（`>= 0`）。 |
| `collision_enabled` | `bool` | 是否启用碰撞。 |
| `levels` | `{ life_add, loss_buff, loss_duration, supply? }[]` | 必填非空：按 `0..N` 排列的本塔强化等级表；`levels[0]` 必须省略 `supply`，`levels[1..]` 须声明非负 `supply`；每级包含非负生命增量 `life_add`（逐级累加至基础 `max_life`）、倒塔增益标识 `loss_buff` 与非负持续时长 `loss_duration`（秒）。 |
| `destroyed_buff` | `{ divide, additive, affects_structures, move_speed_rate, damage_rate, amplify_damage_rate }` | 必填：本塔被摧毁时施加的专用倒塔减益参数（保留 `divide`、`additive`、`affects_structures`、免疫与无敌穿透语义；每座倒塌的塔按自身配置结算并支持双塔叠加）。 |
| `actions` | `Map<action_slug, { supply, economy?, filter?, effects? }>` | 可选（默认 `{}`）：本塔托管的回合临时设施行动，`action_slug` 须在全部塔间全局唯一；战斗可见性由 `!effects.is_empty()` 自动推导（无 `fight_visible` 字段）；`economy` 为可选非空对象 `{ shop_buy_count?, shop_unit_level?, granted?, owed? }`（均须 `>= 0`，`shop_buy_count` 替代旧 `mass_recruit` / `EXTRA_BUYS`）。 |
| `upgrades` | `Map<upgrade_slug, { supply, successor?, grants?, effects? }>` | 可选（默认 `{}`）：本塔托管的永久设施升级，`upgrade_slug` 须在全部塔间全局唯一；`successor` 须引用同一座塔上的升级，且全链无环、单前驱并执行传递互斥（高级升级替换低级）；`grants` 复用 `GrantSpec[]`（设施升级仅允许 `on: "acquire"` 发放不重复 `tactic`）。 |

#### 2. 可部署防御建筑（`kind: "fortification"`）

承载城墙与炮台类建筑（单次部署段数等于 `segment_offsets.len()`）：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `kind` | `"fortification"` | 固定标记。 |
| `footprint` | `{ width, depth }` | 整体部署占地（米）。 |
| `segment_offsets` | `f64[]` | 非空列表：多段建筑沿横轴的相对偏移列表（米），长度决定生成段数。 |
| `recovers` | `i32` | 回收返还补给。 |
| `max_life`、`exp` | 整数 | 单段最大生命与掉落经验。 |
| `rotate_speed` | 小数（度/秒） | 可选（默认 `0`）：炮塔转向速度。 |
| `collider_priority` | 整数 | 寻路碰撞优先级（`1..=16`）。 |
| `radius` | 小数（米） | 受击与碰撞半径。 |
| `enable_block` | `bool` | 可选（默认 `false`）：是否阻挡弹道且允许友方通行（城墙类为 `true`）。 |
| `affected_by_tower_buff`、`enable_search_target` | `bool` | 可选（默认 `false`）：是否受毁塔减益影响、是否允许敌方索敌。 |
| `main_weapon` / `skill_slots` | `AuthorWeaponSpec` / `Map<slot_id, AuthorWeaponSpec>` | 可选（炮台类建筑声明至多 1 个主槽 `"main"`，受 [`skills.md`](skills.md#防御建筑宿主约束) 白名单约束）。 |
| `behaviors` | `BehaviorEffect[]` | 可选（如炮台装填模板 `magazine_reload`，由 `BehaviorOwnerKey::Structure` 托管，见 [`fsm.md`](fsm.md)）。 |

---

### 装置单文件 `rules/entities/contraptions/<contraption>.yaml`

按 `category` 标记联合区分三类战场装置，全部空间与时间参数采用可读十进制（米、秒、倍率）且须可表示为 Q32.32：

- **`category: "shield"`**：`supply`、`energy`（护盾总能量）、`radius`（米）、可选 `footprint`（整米 `{ width, depth }`）。
- **`category: "missile"`**：`supply`、`damage`、`max_life`、`trigger_range`（米）、`splash_radius`（米）、`speed`（米/秒）、`interceptible`（bool）、可选 `footprint`、可选 `buff`（[`BuffSpec`](skills.md#共享结构定义)）。
- **`category: "interceptor"`**：`supply`、`footprint`（整米 `{ width, depth }`）、`max_life`、`exp`、`slot_size`、`path_radius`、`collider_priority`、`intercept`（`{ attack, range_min, range_max, prepare_time, interval, cooling_time, rise_interval, decline, lower_limit, rise, probability }`；校验约束：`attack > 0`、`0 <= range_min < range_max`、`prepare_time >= 0`、`interval > 0 && interval >= prepare_time`、`cooling_time >= 0`、`rise_interval > 0`、`decline / rise / probability ∈ [0, 1]`、`lower_limit ∈ (0, 1]`）。

---

## 规范形式

- 每个实体文件名为 `<slug>.yaml`，`slug` 全包同类别内唯一（且禁止保留字 `true`、`false`、`null`）；
- 单位内 `skill_slots` 按 `order` 升序排列，`technologies` 按 `tech_slug` 字典序排列；
- 等级索引数组从 Lv1 起升序排列；炮口 `indices` 与 `arcs` 严格保持硬件声明顺序；
- 所有默认 `false` 的可选布尔字段值为 `false` 时省略（`deployable`、`has_body` 与防御建筑显式标志除外）；默认 `true` 的可选布尔字段（如 `wears_equipment`）值为 `true` 时省略；所有量纲采用米、秒、度与无量纲小数倍率。

---

## 排除字段

- **实体数字 ID 与展示文案**：不包含 `id`、`localization` 或展示用 `name`（分别归 `compat/native_ids.yaml` 与 `assets/i18n/`）；
- **冗余或无效三态字段**：不保留恒为 `false` 的旧式 `independent_aim` 字段及旧版顶层内联 `attack` / `extra_weapons` / `main_skill`；
- **运行时状态与修正折叠**：布局、科技、装备、专精与增益在运行时动态叠加，不预先折叠至底盘基线；
- **内核算法细节**：时钟步长、Q32.32 运算顺序、随机数流与身份分配算法归模拟器内核私有。

---

## 待决问题

无。
