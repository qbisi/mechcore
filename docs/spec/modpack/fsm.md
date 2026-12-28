# 声明式战斗行为状态机与编译期模板规范（FSM）

## 范围

本契约定义 [`ModPack` v2](pack.md) 中最小洁净室 L3 声明式战斗行为状态机（`Effect::Behavior`）与可选编译期类型化模板目录（`rules/behaviors/<template>.json`）的数据形态、类型校验规则、编译期展开语义与确定性运行时契约。

核心边界：

- **编译期类型化展开、零运行时模板查找**：模板文件仅存在于静态规则编译阶段，在 `mechcore-modpack` 加载与编译 `ModPack` 时按强类型参数校验并展开为与内联状态机完全等价的规范中间表示（`CompiledBehavior`）；`mechcore-simulation` 仅消费预编译 IR，不读取模板也不解析任意脚本或字符串反射路径（禁止 `var:*` / `tech:*` / `source:*`）。
- **零能力标记膨胀与零 `Actor` 膨胀**：本规范属于 `capabilities: ["builtin_v2"]` 能力集，不引入独立能力名；运行时通过稀疏旁路状态表（`BehaviorSystem`，按稳定实体编号索引）挂载，每个行为实例仅持有固定最小状态（当前状态下标、整型计数器 `counter`、循环计数器 `cycles`、Q32.32 计时器、EMP 禁用标志），不向核心战斗实体添加字段，也不维护自由键值变量表。
- **可逆叠加与一等 EMP 策略**：状态附着的叠加层在入态时自动施加、在离态 / EMP 压制 / 死亡 / 战斗结束时自动撤除并精确还原原值；EMP 禁用语义由一等字段 `emp_policy` 显式声明，不再由零散标志拼凑。

与相邻契约的职责边界：

- [`pack.md`](pack.md)：定义 `rules/behaviors/*.json` 在目录树、RFC 7396 叠层合并（含 `null` 墓碑删除）与 `blake3` 规则指纹中的归属；
- [`unit.md`](unit.md)：定义单位底盘、技能槽位与 `technologies` 声明；
- [`skills.md`](skills.md)：定义统一 `effects: Effect[]` 联合类型及 `deployment_trait`（含 `rvo_team_group`）；
- [`architecture.md`](../simulation/architecture.md)：定义战斗单步阶段顺序（步前 `OnPreStep`、移动后 `OnPostMove`、死亡清理 `OnDeath`、战终收尾 `OnFightEnding`）与确定性不变量。

---

## 完整字段形态

### 1. 编译期类型化模板（`rules/behaviors/<template>.json`）

模板文件位于 `rules/behaviors/`，文件名主干（`<template>`）须满足规范标识规则（`^[a-z][a-z0-9_]{0,63}$`），顶层严格启用 `deny_unknown_fields`：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `params` | `Map<slug, ParamType>` | 可选（默认 `{}`） | 强类型参数声明表；`ParamType` 闭合取值为 `"meters"`、`"seconds"`、`"rate"`、`"integer"`、`"integer_curve"`、`"boolean"`。 |
| `initial` | `string` | 必填 | 初始状态标识，必须存在于 `states` 中。 |
| `emp_policy` | `EmpPolicy` | 可选（默认 `"suspend"`） | EMP 压制策略：`"suspend"`、`"reset"` 或 `"explicit"`。 |
| `states` | `Map<slug, StateSpec>` | 必填（非空） | 状态定义表（按状态标识字典序编译为稠密下标 `0..N`），每项含可选 `overlays[]` 与入态动作 `on_enter[]`。 |
| `transitions` | `TransitionSpec[]` | 可选（默认 `[]`） | 按声明顺序求值的确定性迁移规则数组，每项可附带迁移前执行的 `actions[]`。 |

模板内部所有类型化标量槽位均接受**字面量**或**命名参数引用对象** `{"param": "<name>"}`（严格启用 `deny_unknown_fields`）：

- 任一 `{"param": "<name>"}` 引用的参数名必须在 `params` 中声明，且声明量纲必须与该槽位的期望量纲严格一致；
- 模板中字面量在加载期即执行有限性与边界校验。

### 2. 调用形态（`Effect::Behavior`）

在 [`skills.md`](skills.md#统一效果原语effects) 的 `effects[]` 中，`type: "behavior"` 支持两种严格互斥的形态（均启用 `deny_unknown_fields`，禁止混写模板字段与内联状态机字段）：

1. **模板引用**：
   ```json
   {
     "type": "behavior",
     "template": "dynamic_rvo_spacing",
     "params": {
       "move_radius": 3.4,
       "near_target_threshold": 25
     }
   }
   ```
   - `template` 必须命中合并后的 `rules/behaviors/<template>.json`；
   - `params` 必须与模板声明的参数集合完全一一对应（缺少必填参数、出现未声明多余参数或实参类型不匹配一律 fail-closed 拒绝：`boolean` 仅接受布尔，`integer` 仅接受整数，`integer_curve` 仅接受长度为 9 的整数等级表，`meters`/`seconds`/`rate` 接受有限整数或小数并拒绝布尔）。
2. **内联状态机**：
   ```json
   {
     "type": "behavior",
     "initial": "idle",
     "emp_policy": "suspend",
     "states": { "idle": {}, "active": { "overlays": [] } },
     "transitions": []
   }
   ```
   - 直接声明 `initial`、可选 `emp_policy`、`states` 与可选 `transitions`，内部仅使用具体字面量；
   - 模板展开与内联声明最终编译出逐字段等价的 `CompiledBehavior`。

### 3. 一等 EMP 策略（`emp_policy`）

针对受 EMP 压制的科技所属行为实例（装备及 `emp_immune: true` 科技不受压制）：

| 取值 | 行为语义 |
| --- | --- |
| `"suspend"`（默认） | 禁用期间暂停迁移求值并暂时撤除当前状态的活跃叠加层；解除禁用后原地恢复当前状态的叠加层并继续运行。 |
| `"reset"` | 禁用时撤除当前叠加层并将实例重置为 `initial` 状态（同时将计数器与计时器归零），禁用期间暂停求值；解除禁用后重新施加 `initial` 状态叠加层。 |
| `"explicit"` | 禁用期间保持活跃，不自动撤除叠加层，在禁用/解除瞬间依次派发 `on_emp_disabled` / `on_emp_enabled` 钩子，允许守卫读取 `emp_disabled` 显式迁移。 |

### 4. 生命周期钩子（`on`）

| 钩子名 | 触发时机 |
| --- | --- |
| `on_pre_step` | 单步阶段 3（步首快照之后、并行预搜索之前），按确定性单位更新序派发；若引发属性叠加变更则同步刷新步首射程快照。 |
| `on_post_move` | 单步阶段 4（移动控制之后、RVO 位置步进之前），逐单位派发。 |
| `on_damaged` | 宿主单位承受实际生命损耗（`> 0`）后即时派发，使同帧后续受击立即观察到状态迁移结果。 |
| `on_primary_hit` | 宿主单位主技能产生主命中（含敌方能量护盾吸收）后即时派发。 |
| `on_death` | 单步阶段 6 死亡清理时派发，随后强制撤除该单位全部活跃行为叠加层并停用实例。 |
| `on_fight_ending` | 单步阶段 10 正常收盘或超时强停时派发，随后强制撤除全部残留活跃叠加层并停用实例。 |
| `on_emp_disabled` | 单位科技进入 EMP 禁用态时向 `emp_policy: "explicit"` 实例即时派发。 |
| `on_emp_enabled` | 单位科技解除 EMP 禁用态时向 `emp_policy: "explicit"` 实例即时派发。 |

### 5. 守卫表达式（`guard`）

迁移的 `guard` 省略时等价于 `always`；所有复合守卫强制非空且最大嵌套深度上限为 `16`：

| `kind` | 字段 | 语义 |
| --- | --- | --- |
| `always` | 无 | 恒为真。 |
| `all` | `guards: Guard[]`（非空） | 逻辑与（短路求值）。 |
| `any` | `guards: Guard[]`（非空） | 逻辑或（短路求值）。 |
| `not` | `guard: Guard` | 逻辑非。 |
| `has_lock_target` | 无 | 单位当前持有已解析的锁定目标引用（含同步尚未清锁的锁定目标；清锁后为 `false`）。 |
| `lock_target_edge_distance` | `op: "lt" \| "le" \| "eq" \| "ne" \| "ge" \| "gt"`、`value`（米，`>= 0`） | 存在当前持有的锁定目标且双方边到边 Q32.32 距离按容差定点比较（`fpoint_*`）满足 `op`；无锁定目标时求值为 `false`。 |
| `counter` | `op: "lt" \| "le" \| "eq" \| "ne" \| "ge" \| "gt"`、`value`（整数） | 将实例整型计数器 `counter` 与 `value` 按 `op` 比较。 |
| `cycles` | `op: "lt" \| "le" \| "eq" \| "ne" \| "ge" \| "gt"`、`value`（整数） | 将实例循环计数器 `cycles` 与 `value` 按 `op` 比较。 |
| `emp_disabled` | 无 | 该行为实例当前处于 EMP 压制状态。 |

### 6. 可逆状态叠加层（`states.<state>.overlays[]`）

开战进入战斗时（`S(0)` 之前）为非行进存活单位自动激活 `initial` 状态叠加层；延迟到达（`travelling`）单位在存活抵达战场时激活：

| `type` | 字段与约束 | 语义与撤销 |
| --- | --- | --- |
| `rvo_team_radius` | `radius`（米，量化后 `> 0`）；单状态内至多声明 1 条 | 覆写该单位在同型 RVO 分组中的避障半径；撤除时自动回退至单位基础 `rvo.inner_radius`。若同一单位上两个行为实例同时持有活跃 `rvo_team_radius`，运行时显式 fail-closed 拒绝。 |
| `stat_modifiers` | 至少 1 项非零字段：`max_life_rate`、`armor_add`（`>= 0`）、`amplify_damage_rate`、`move_speed_add`、`move_speed_rate`、`damage_rate`、`attack_range_add`、`attack_range_rate`、`attack_interval_add`、`attack_interval_rate`、`splash_range_add`、`min_attack_range_add`、`projectile_speed_add`、`projectile_count_add`、`projectile_release_interval_add`、`projectile_scatter_radius_add`、`projectile_life_rate` | 以唯一实例来源标记（`OverlaySource::Behavior { unit_id, instance_index }`）写入单位/技能叠加层并重算衍生属性（含生命比例缩放与 RVO 最大移速同步）；离态/撤除时按同一来源全量移除并逐比特还原原属性。 |

### 7. 确定性状态动作（`states.<state>.on_enter[]` 与 `transitions[].actions[]`）

动作数组按声明顺序执行。入态动作 `on_enter` 在开战/延迟到达激活初始状态、EMP `reset` 恢复初始状态与每次跨状态迁入目标状态时运行；迁移附带动作 `transitions[].actions` 在切换状态之前执行：

| `kind` | 字段与约束 | 语义 |
| --- | --- | --- |
| `set_counter` | `value`（整数） | 将 `counter` 设为 `value`。 |
| `add_counter` | `by`（整数） | 按饱和加法执行 `counter += by`。 |
| `set_counter_linear` | `base`（整数）、`step`（整数） | 按当前 `cycles` 计算 `counter = base + cycles * step`。 |
| `add_cycles` | `by`（整数） | 按饱和加法执行 `cycles += by`。 |
| `spawn_temporary_shield` | `radius`（米，`> 0`）、`energy`（正整数或 9 级 `integer_curve`） | 在宿主当前 `(x, z)` 位置生成一个与宿主解耦的单回合临时友方能量护盾（`source_kind = spawned_temporary`、`round_policy = destroy_at_round_end`，按单位等级取 `energy`）并排队写入 `shield_created` 事件。 |

### 8. 迁移规则（`transitions[]`）

每条迁移包含 `from`（`"*"` 通配符、单个状态标识或非空状态标识数组，数组中禁止混入 `"*"`）、`on`（钩子名）、可选 `guard`、可选 `actions[]` 与目标状态 `to`（须为已声明状态）。单次钩子派发对同一实例按声明序执行**至多一次**匹配迁移（单步确定性求值，天然杜绝同帧死循环；目标等于当前状态的自迁移按顺序执行 `actions`，保留现有叠加层不变且不重复执行 `on_enter`）。

---

## 规范形式

- 模板文件名、参数名、状态标识均使用规范蛇形标识（`snake_case`）；
- 所有十进制米、秒与倍率字段采用可读 JSON 十进制，编译期按 `trunc(v * 2^32)` 向零截断量化为 Q32.32，禁止写入原始 Q32 整数；
- `emp_policy` 等于默认 `"suspend"`、`params` / `overlays` / `transitions` 为空、`guard` 等于 `always` 时省略；
- 跨单位复用的状态机应抽离至 `rules/behaviors/<template>.json`，静态 RVO 分组能力通过 `{"type": "deployment_trait", "trait": "rvo_team_group"}` 与动态半径切换状态机正交组合。

---

## 排除字段

- **旧版 `behaviors_v2` 能力与单位内联 `behaviors[]`**：禁止在 `pack.json` 中声明 `"behaviors_v2"` 能力，禁止在 `rules/entities/units/<unit>.json` 顶层声明 `behaviors` 字段，禁止旧版 `{"machine": ...}` 模板格式；
- **非封闭脚本与字符串反射路径**：禁止任意脚本语言、自由变量表及 `var:*` / `param:*` / `tech:*` / `source:*` / `q32:*` 反射表达式；
- **单场战斗运行时快照**：模板与效果仅表达静态规则，不承载单局临时计数器或实体数字 ID。

---

## 待决问题

无。
