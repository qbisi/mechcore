# 声明式战斗状态机规范（`behaviors_v2`）

## 范围

本契约定义 [`ModPack` v2](pack.md) 中声明式战斗有限状态机（`behaviors_v2`）的 JSON 格式、参数化模板绑定、单位私有状态机、十进制数值表达式、事件投递、状态转换、守卫与动作语义。

与相邻契约的职责边界：

- [`pack.md`](pack.md)：定义 `behaviors_v2` 能力声明、`rules/behaviors/<template>.json` 目录装配、叠层合并与内容指纹；
- [`unit.md`](unit.md)：定义单位文件内联私有 `behaviors[]` 的挂载位置；
- [`skills.md`](skills.md)：定义 `Effect { "type": "behavior", "template", "params" }` 的参数传递契约、统一 `BuffSpec` / `TerrainSpec` 与槽位抢占接口；
- [`architecture.md`](../simulation/architecture.md)：定义战斗主循环阶段顺序、三通道属性求值与确定性不变量。

---

## 完整字段形态

`behaviors_v2` 包含两类等价的状态机载体：

1. **共享参数化模板**（`rules/behaviors/<template>.json`）：文件顶层为 `{ "machine": BehaviorMachine }`（可选 `"schema_version": 2`，省略默认 `2`；`machine.id` 可省略并默认等于文件名 `<template>`，显式填写时须与文件名一致）。
2. **单位私有状态机**（`rules/entities/units/<unit>.json` 的 `behaviors[]` 数组）：直接包含 `BehaviorMachine` 对象，无需外层包装，须显式填写 `id`，作用域限定于所属单位。

下例展示一个通过 `Effect::behavior` 复用的参数化模板（`rules/behaviors/periodic_shield.json`）：

```json
{
  "machine": {
    "bind": { "kind": "effect" },
    "vars": { "count": 0 },
    "initial": "ready",
    "states": [{ "name": "ready" }],
    "transitions": [
      {
        "on": "main_attack_performed",
        "from": ["ready"],
        "actions": [{ "op": "add_var", "var": "count", "value": 1 }]
      },
      {
        "on": "main_attack_performed",
        "from": ["ready"],
        "guard": { "op": "var_cmp", "var": "count", "cmp": "ge", "rhs": "param:threshold" },
        "actions": [
          { "op": "sub_var", "var": "count", "value": "param:threshold" },
          { "op": "create_shield", "radius": "param:radius", "energy": "level(param:energy)" }
        ]
      }
    ]
  }
}
```

### 状态机 `BehaviorMachine` 字段

| 字段 | 类型与约束 |
| --- | --- |
| `id` | 规范 `slug`；共享模板文件中可省略（默认等于文件名 `<template>`，全包唯一），单位私有行为必填（在本单位内唯一）。 |
| `bind` | 必填绑定声明，见下表。 |
| `initial` | 必填字符串，引用一个已声明状态。 |
| `states` | 必填数组，1 至 32 个状态，`name` 在本机内唯一。 |
| `transitions` | 必填数组，按声明顺序匹配，允许为空。 |
| `vars` | 寄存器名到初值的映射（默认空，最多 4 项）。初值为有符号 64 位整数，或 `"q32:<decimal>"`（经向零截断量化为 Q32.32 初值）。 |
| `params` | 可选默认参数表（可被 `Effect::behavior.params` 覆写）。 |
| `phase` | 接收 `tick` 的阶段，默认 `"none"`。 |
| `initial_order` | 开战注册顺序，默认 `"unit_id"`（另支持 `"team_position"`、`"position_id"`、`"position"`）。 |
| `invert_air_targeting` | 布尔值，默认 `false`（由状态机模板唯一声明，不在调用点重复）。 |
| `export_elapsed_var` | 可选寄存器名，指定录制快照读取的计时值。 |

### 绑定模式（`bind`）

`behaviors_v2` 彻底移除旧版按内部类名绑定的 `tech_kind` 与 `sources`，统一为 4 种干净绑定模式：

| `bind.kind` | 必填字段 | 语义 |
| --- | --- | --- |
| `effect` | 无 | **参数化模板标准绑定**：由任意单位科技或装备上的 `Effect { "type": "behavior", "template": "<id>", "priority"?, "params" }` 显式实例化。同一单位上多个同模板来源按 `priority`（`"equipment"` > `"tech"`）仲裁胜出者；装备胜出时 EMP 不暂停该实例。 |
| `slot` | `slot`（单位私有行为中宿主隐式为当前单位；共享模板可附加 `unit`） | 绑定宿主指定 `slot_id` 技能槽，驱动 `gated` / `fsm_controlled` 槽位的同步授权、临时/永久抢占与形态接管。 |
| `skill_effect` | `effect`（取值 `"explosion"`） | 系统级绑定：匹配携带 `on_cast.self_destruct` 的技能槽位。 |
| `buff_source` | 无 | 系统级绑定（全包至多声明 1 次）：为每个装配的 `buff_trigger` 增益来源维护独立实例、计时器与范围成员列表。 |

### 状态 `states[]`

每个状态包含必填 `name` 与可选进入/退出行为：

- `overlays`：属性修正数组，每项声明 `{ channel: "unit"|"skill", stat, mode: "rate"|"value"|"meters", value }`，进入时求值并在退出时自动撤销。
- `refresh_life_on_enter`、`refresh_life_on_exit`：布尔值，默认 `false`。
- `visibility`：可选 `"normal"` \| `"disappear"` \| `"stealth"`。
- `motion_stop`、`export_elapsed`：布尔值，默认 `false`。
- `hit_history`：可选 `{ window, main, extra }`（仅非初始状态），`window` 为秒数表达式，`main`/`extra` 为布尔或 `scope:main`/`scope:extra` 标志。

### 转换 `transitions[]`

每条转换包含必填 `on`（事件名）与非空 `from`（状态名数组，`"*"` 匹配全部状态），以及可选 `guard`、`actions`、`to` 与 `stop`（指定 `to` 时默认 `true`，否则默认 `false`）。命中并切换状态时严格按「旧状态退出 → 转换动作 → 新状态进入」执行。

---

## 十进制数值与标志表达式

`behaviors_v2` 中全部物理量字段（`ratio`、`delay`、`duration`、`step_time`、`max_life_rate`、`window`、`radius`、`rate`、`multiplier`）均直接接收可读 JSON 十进制数（经向零截断量化为 Q32.32）或下列字符串表达式，禁止出现原始 Q32 大整数：

| 表达式 | 语义 |
| --- | --- |
| `var:<name>` | 读取本实例对应寄存器当前值。 |
| `param:<key>` | 读取绑定 `Effect::behavior.params`（或模板 `params` 默认值）中的参数；Q32 语境字段自动按向零截断量化为 Q32.32，整数字段按原整数读取，枚举字段（如 `state_condition`、`damage_basis`、`kinds`）按语义枚举解析。 |
| `steps(param:<key>)` | 将十进制秒数参数按逻辑步长向下取整为非负逻辑步数。 |
| `level(param:<key>)` | 按持有者 1-based 等级索引读取标量或数组参数（越界钳制至末项）。 |
| `q32:<decimal>` | 显式将十进制字面量向零截断为 Q32.32 整数存入通用寄存器（如 `"q32:-1"`）。 |
| `const:logic_delta` | 每逻辑步时长的 Q32.32 值。 |
| `main_range` | 当前主槽有效攻击射程（Q32.32 米）。 |
| `scope:main`、`scope:extra` | 读取绑定 `Effect::behavior.skill_scope` 是否涵盖主槽或副槽。 |
| `skill:damage_basis`、`skill:multiplier`、`skill:splash`、`skill:friendly_fire`、`skill:terrain` | 读取 `skill_effect` 绑定技能的自爆参数与死亡地形配置。 |
| `buff:delay_steps`、`buff:interval_steps` | 读取 `buff_source` 绑定来源的延迟与周期步数。 |

---

## 事件、守卫与动作原语

### 周期阶段与注册顺序

- `phase` 取值：`none`、`tick_start`、`after_deployment`、`after_hit_expiry`、`after_collisions`、`post_terrain`、`before_repair`、`late_healing`（对应步序见 [`architecture.md`](../simulation/architecture.md#单帧推进序与随机流契约)）。
- 生命周期与战斗事件：`fight_start`、`mid_join`、`death`、`fight_ending`、`tech_disable`、`tech_enable`、`before_tech_apply`、`after_tech_remove`、`main_attack_started`、`main_attack_performed`、`main_skill_reset`、`attack_performed`、`life_changed`、`damaged`、`main_hit`、`lethal_hit`、`recent_target_death`、`fatal_damage`、`before_death_explosions`、`death_effect`、`skill_release`、`move_enter_started`、`move_exit_started`、`move_exit_finished`、`timer_fired`。
- 槽位控制事件：`slot_start_check`（同步起手授权，默认拒绝）、`slot_leave_idle`、`slot_enter_idle`、`slot_blow_committed`、`slot_cycle_completed`、`preemptive_check`。
- 增益来源事件：`buff_tick`、`buff_hit`、`buff_counter`、`buff_damaged`。

### 守卫与动作集合

- **逻辑与比较守卫**：`all`、`any`、`not`、`var_cmp`（`eq`/`ne`/`gt`/`ge`/`lt`/`le`/`fpoint_gt`/`fpoint_ge`/`fpoint_lt`，定点容差 43 原始单位）、`tick_mod`、`tech_enabled`、`fpoint_life_ratio_le`、`trunc_life_ratio_le`、`life_ratio_le`、`flag_is_true`。
- **单位、空间与槽位守卫**：`alive`、`invincible`、`below_max_life`、`is_travelling`、`not_travelling`、`underground`、`damage_gt_zero`、`main_searcher_active`、`has_enemy_in_main_range`、`has_target`、`distance_cmp`（`edge2d`/`signed_edge2d`）、`physical_domain_is`、`can_preempt`、`has_permanent_preemption`、`main_at_rest`、`slot_target_in_range`、`has_slot`、`event_slot_is`、`has_skill_effect`、`bound_main_skill`、`skill_registered`、`death_effects_active`、`buff_trigger_is`、`buff_disables_technology`、`buff_switchable`、`buff_unit_owned`、`original_team`、`buff_enabled`、`buff_repeats`。
- **状态与效果动作**：
  - 寄存器与计时器：`set_var`、`add_var`、`sub_var`、`schedule_timer { delay, allow_dead? }`、`cancel_timers`。
  - 单位与物理域：`refresh_life`、`enter_motion_idle`、`set_visibility`、`conceal`、`set_physical_domain`、`set_modifier_domain`、`reduce_move_exit_time { rate }`、`clear_command`、`set_body_enabled`。
  - 槽位与抢占：`authorize_slot_start`、`try_preempt { kind: "transient"|"permanent" }`、`release_preemption`、`lock_slot`、`unlock_slot`、`reset_slot`、`set_motion_driver`。
  - 生命、伤害、护盾、增益与地形：`heal_self { flat, max_life_rate }`、`heal_area { flat, max_life_rate, radius, include_air, include_enemies, units_only }`、`restore_life { max_life_rate, ignore_disable }`、`share_target_max_life { radius_m_by_level, minimum }`、`area_damage { damage, radius, include_allies, scale_with_tower, chain }`、`queue_death_effect`、`self_destruct`、`create_shield { radius, energy }`、`create_terrain { source, position }`、`clear_terrain { radius_m, add_collision_floor?, kinds }`、`apply_buff { target }`、`set_buff_enabled { enabled }`、`apply_self_buff { buff: BuffSpec }`（内联统一 `BuffSpec`，使用 `slug` 与十进制时间，无数字 `id`）。

---

## 规范形式

- 共享模板文件省略等于默认值的 `schema_version: 2` 与重复文件名的 `machine.id`（显式声明时须分别为 `2` 与文件名 `<template>`）；
- 单位私有行为作为数组置于 `rules/entities/units/<unit>.json` 的 `behaviors` 字段中，并显式声明本单位内唯一的 `id`；
- 所有数值参数、阈值与延时采用可读十进制，所有地形种类与状态条件采用语义字符串，转换与动作严格保留声明数组顺序。

---

## 排除字段

- **运行时实例状态**：实例 ID、寄存器当前值、命中历史记录、范围成员队列、计时器句柄与待结算死亡队列均属于单场战斗运行时；
- **旧版类名绑定与原始 Q32 字段**：禁止 `bind.kind = "tech_kind"` / `"sources"`、禁止 `tech:*` / `source:*` 跨表隐式字段读取、禁止 `*_q32` 原始定点大整数字段与数字增益 `id`；
- **非封闭脚本**：不接受任意脚本语言、自由路径反射或未注册原语。

---

## 待决问题

无。
