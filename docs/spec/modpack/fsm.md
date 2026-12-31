# 声明式战斗行为状态机与编译期模板规范（FSM）

## 范围

本契约定义 [`ModPack` v2](pack.md) 中最小洁净室 L3 声明式战斗行为状态机（`Effect::Behavior`）与可选编译期类型化模板目录（`rules/behaviors/<template>.fsm`）的数据形态、类型校验规则、编译期展开语义与确定性运行时契约。

核心边界：

- **编译期类型化展开、零运行时模板查找**：模板文件仅存在于静态规则编译阶段，在 `mechcore-modpack` 加载与编译 `ModPack` 时按强类型参数校验并展开为与内联状态机完全等价的规范中间表示（`CompiledBehavior`）；`mechcore-simulation` 仅消费预编译 IR，不读取模板也不解析任意脚本或字符串反射路径（禁止 `var:*` / `tech:*` / `source:*`）。
- **运行时隔离**。行为挂在稀疏旁表上，实例共享只读机器并独立保存当前状态、局部槽位及生命周期。
- **可逆叠加与一等 EMP 策略**：状态附着的叠加层（`rvo_team_radius`、`stat_modifiers`、`visibility`、`scaled_stat_modifiers`、`team_anchor`、`motion_stop`、`export_siege_elapsed`）在入态时自动施加、在离态 / EMP 压制 / 死亡 / 战斗结束时自动撤除并精确还原原值；EMP 禁用语义由一等字段 `emp_policy` 显式声明，不再由零散标志拼凑。

与相邻契约的职责边界：

- [`pack.md`](pack.md)：定义 `rules/behaviors/*.fsm` 在目录树、模板整体替换和删除与 `blake3` 规则指纹中的归属；
- [`unit.md`](unit.md)：定义单位底盘、技能槽位与 `technologies` 声明；
- [`skills.md`](skills.md)：定义统一 `effects: Effect[]` 联合类型及 `deployment_trait`（含 `rvo_team_group`）；
- [`architecture.md`](../simulation/architecture.md)：定义战斗单步阶段顺序（步前 `OnPreStep`、移动后 `OnPostMove`、死亡清理 `OnDeath`、战终收尾 `OnFightEnding`）与确定性不变量。

---

## 完整字段形态

### 编写 .fsm 源文件

目录包和源文件 ZIP 在平铺的 `rules/behaviors/` 中每个模板只放一份 UTF-8 源文件，以文件名主干为 ID。实体只引用模板。源文件开头用 `skill` 或 `movement` 标出类别。空白分隔词，支持 `//`、`#` 行注释和 JSON 双引号字符串。声明放在状态之前。以下示例每次生命未满且计时达标时治疗一次。

```text
skill
param interval: seconds = 1s
param life_rate: rate
timer pulse
initial ready
emp_policy suspend
let injured = guard.life_below_max()

rule reset {
    on death -> ready { pulse = 0s }
}

state ready {
    on post_deployment_tick if injured && pulse.next >= interval -> ready {
        pulse = 0s
        heal_self(life_rate)
    }
    on post_deployment_tick if injured -> ready { advance pulse }
    use reset
}
```

- `param name: type` 声明参数。可追加 `= literal` 指定默认值，调用实参优先。参数名直接引用。`heal_self(life_rate)` 等同 `heal_self(life_rate: life_rate)`。原语字段使用下文 JSON 中的字段名，枚举可用裸标识符，和参数同名时加引号。对象用 `{key: value}`，数组用 `[a, b]`。原语参数中的数值按字段指定的单位书写。
- `state name { ... }` 内用 `overlay name(...)` 声明状态效果、`enter action(...)` 声明入态动作。迁移为 `on event [if guard] -> target [{ actions }]`，目标写保留字 `stay` 表示保持当前状态（不可用作状态名）。技能钩子省略 `on_`，跨机事件写作 `movement.emerge_finish`。动作按出现次序执行，后续动作读取前面赋值的结果。自环不重复执行 enter。
- `rule name { on ... }` 可以包含多条迁移，其中 `-> stay` 在 `use name` 展开时绑定为所在状态名。状态内的 `use name` 逐条按原位置展开。无共享状态块、全局事件或隐式优先级。每次事件只执行当前状态首条命中的迁移。规则不可递归，未使用的规则报错。
- Guard 用 `guard.name(...)`、布尔参数、比较和已声明的 `let` 条件组合。`!`、`&&`、`||` 优先级依次降低，括号可改变组合。比较支持 `== != < <= > >=`。条件按事件求值，let 不持有状态。
- 技能持久变量写作 `var name: integer`，也支持 `boolean`、`rate`、`meters`。独立计时器写作 `timer name`。零初始化，暂停保留，重置清零。编译时静态分槽，实例前三槽以内采用内联存储。赋值支持 `=`、`+=`、`-=`。表达式数值为整数、秒 `1.5s`、米 `20m` 或倍率 `0.5x`。加减要求同量纲，乘法要求至少一个整数，先乘后加减。整数逐运算饱和到 i32，定点数饱和到 Q32.32。布尔值只支持相等或不等比较。
- `advance t` 等价于 `t = t.next`。`t.next` 仅读取推进一个逻辑步后的值。默认时间比较使用内核容差，`exact(t.next) >= interval` 使用原始定点比较。`steps(duration)` 将秒数按内核步长换算为非负整步。调度回调 `schedule_timer` 仍由宿主触发。
- `scaled_stat_modifiers(source: kills, damage_rate_per_counter: bonus)` 在指定整数槽变化时刷新。`export_siege_elapsed(source: elapsed)` 从指定计时器导出。绑定在状态上。同一状态的缩放来源必须一致。
- 运动机使用自身事件名。模板级 `exposed_actions`、`arrival`、`combat` 后接对象，状态级 `phase`、`export_states` 后接值。运动原语见下文，迁移可在目标后写 `pass_through`。运动计时器使用 `start_timer` 与里程碑事件，沿用运动状态图校验。

### 规范 JSON 的边界

`rules_file`、内存注入及 `rules` RPC 采用以下结构化 JSON。模板包含展开后的有序迁移、完整状态、动作与引用，省略源注释和别名。模板级 `defaults` 为参数名到默认值的映射，技能 `variables` 为变量名到类型的映射，计时器类型为 `timer`。源文件的 `on` 每条生成一个单状态 `from`。Rust 编译指令、槽位下标和运行时数据不进入协议。

`assign` 动作包含 `variable` 和表达式 `value`。`compare` 守卫包含 `left`、`op`、`right` 和可选的 `exact`。表达式是整数、布尔值、单键对象（`param`、`local`、`next` 对应名字，`seconds`、`meters`、`rate` 对应数值，`steps` 对应子表达式），或 `{"op":"+","left":{"local":"hits"},"right":1}` 一类二元表达式。表达式和规则展开有深度与总量限制。以下表格按规范树列举，目录源中使用具名变量和计时器替代固定槽的 JSON 操作。

### 1. 编译期类型化模板（`rules/behaviors/<template>.fsm`）

`rules/behaviors/` 为平铺目录（禁止嵌套子目录），文件名主干 `<template>` 须满足 `^[a-z][a-z0-9_]{0,63}$` 且禁止保留字 `true`/`false`/`null`，顶层严格启用 `deny_unknown_fields`，规范树通过顶层 `"kind"` 字段严格区分两类编译期模板（所有模板共享同一 `<template>` 命名空间，但在解析、校验与调用点强类型隔离）：

#### 1.1 技能/战斗行为状态机模板（`kind: "skill"`，默认）

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `kind` | `"skill"` | 可选（默认 `"skill"`） | 显式状态机类别标记；与 `"movement"` 互斥。 |
| `params` | `Map<slug, ParamType>` | 可选（默认 `{}`） | 强类型参数声明表；`ParamType` 闭合取值为 `"meters"`、`"seconds"`、`"rate"`、`"integer"`、`"integer_curve"`、`"boolean"`。 |
| `defaults` | `Map<slug, ParamValue>` | 可选（默认 `{}`） | 参数默认值表；键必须已声明于 `params`，值类型须与对应 `ParamType` 一致，调用点未传参时补齐。 |
| `variables` | `Map<slug, LocalType>` | 可选（默认 `{}`） | 具名持久局部槽位声明表；`LocalType` 闭合取值为 `"integer"`、`"timer"`、`"boolean"`、`"rate"`、`"meters"`，不得与 `params` 重名。 |
| `initial` | `string` | 必填 | 初始状态标识，必须存在于 `states` 中。 |
| `start_phase` | `StartPhase` | 可选（默认 `"post_presearch"`） | 开战激活相位：`"early"`（在开局射速采样与预搜索前激活，供域切换使用）或 `"post_presearch"`（默认，在部署护盾定型与预搜索后激活）。 |
| `emp_policy` | `EmpPolicy` | 可选（默认 `"suspend"`） | EMP 压制策略：`"suspend"`、`"reset"` 或 `"explicit"`。 |
| `states` | `Map<slug, StateSpec>` | 必填（非空） | 状态定义表（按状态标识字典序编译为稠密下标 `0..N`），每项含可选 `overlays[]` 与入态动作 `on_enter[]`。 |
| `transitions` | `TransitionSpec[]` | 可选（默认 `[]`） | 按声明顺序求值的确定性迁移规则数组，每项可附带迁移前执行的 `actions[]`。 |

#### 1.2 单位运动状态机模板（`kind: "movement"`）

源文件以 `movement` 开头，规范树必须声明 `"kind": "movement"`，供单位 [`UnitSpec.locomotion`](unit.md#特殊过渡运动配置locomotion) 通过 `{"template": "<slug>", "params": {...}}` 复用；在编译与调用点与技能模板严格隔离（技能 `Effect::Behavior` 不可引用 `kind: "movement"` 模板，单位 `locomotion` 不可引用 `kind: "skill"` 模板）：

- `params` 支持 `"seconds"`、`"meters"`、`"integer"`、`"boolean"` 四类量纲，并支持可选 `defaults`（`Map<slug, ParamValue>`）声明参数默认值；
- 采用与技能状态机一致的显式状态图结构：`initial`、`states`（含 `phase`、`export_states`、可逆 `overlays` 与 `on_enter`）、`transitions`（确定性 `(from, on) -> to` 迁移表与 `actions`）、`exposed_actions`（显式声明可供技能 FSM 调用的受控动作与允许事件窗口）以及可选 `arrival` / `combat` 策略；
- `start_timer.{duration, milestone}`、`arrival.{exit_range, check_lock_under_waypoint}` 与 `combat.*` 槽位均支持字面量或 `{"param": "<name>"}` 引用，在包与目录编译期单遍校验并编译为统一的 `CompiledMovementMachine` IR（与内联运动状态机完全等价，零运行时模板查找）。

模板内部所有类型化标量槽位均接受**字面量**或**命名参数引用对象** `{"param": "<name>"}`（严格启用 `deny_unknown_fields`）：

- 任一 `{"param": "<name>"}` 引用的参数名必须在 `params` 中声明，且声明量纲必须与该槽位的期望量纲严格一致（例如禁止将 `meters` 参数绑定到 `seconds` 槽位）；该量纲校验在模板静态校验（`validate`）与实参实例化（`compile_with_args`）两处完全一致地强制执行；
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
   - `template` 必须命中合并后的 `rules/behaviors/<template>.fsm`（且 `kind` 必须为 `"skill"`）；
   - `params` 补齐默认值后必须与模板声明的参数集合完全一一对应（缺少必填参数、出现未声明多余参数或实参类型不匹配一律 fail-closed 拒绝：`boolean` 仅接受布尔，`integer` 仅接受整数，`integer_curve` 接受单个整数或非空整数数组［按 1 基等级查表并钳制于末项］，`meters`/`seconds`/`rate` 接受有限整数或小数并拒绝布尔）。
2. **内联状态机（仅规范 JSON 和内存）**：
   ```json
   {
     "type": "behavior",
     "initial": "idle",
     "emp_policy": "suspend",
     "states": { "idle": {}, "active": { "overlays": [] } },
     "transitions": []
   }
   ```
   - 直接声明 `initial`、可选 `emp_policy`、可选 `start_phase`（默认 `"post_presearch"`）、`states` 与可选 `transitions`，内部仅使用具体字面量；
   - 模板展开与内联声明最终编译出逐字段等价的 `CompiledBehavior`。

### 3. 一等 EMP 策略（`emp_policy`）

针对受 EMP 压制的科技所属行为实例（装备及 `emp_immune: true` 科技不受压制）：

| 取值 | 行为语义 |
| --- | --- |
| `"suspend"`（默认） | 禁用期间暂停迁移求值并暂时撤除当前状态的活跃叠加层；解除禁用后原地恢复当前状态的叠加层并继续运行。 |
| `"reset"` | 禁用时撤除当前叠加层并将实例重置为 `initial` 状态（同时将具名局部槽位、计数器与计时器归零），禁用期间暂停求值；解除禁用后重新施加 `initial` 状态叠加层。 |
| `"explicit"` | 禁用期间保持活跃，不自动撤除叠加层，在禁用/解除瞬间依次派发 `on_emp_disabled` / `on_emp_enabled` 钩子，允许守卫读取 `emp_disabled` 显式迁移。 |

### 4. 触发器（`on`）：生命周期钩子与提供者事件

迁移的 `on` 字段接受两种形态：

1. **内建生命周期钩子**（字符串，见下表）；
2. **提供者机事件对象** `{"machine": "movement", "event": "<slug>"}`：订阅宿主单位对应状态机（如基础运动能力）公开导出的事件（例如潜地导出的 `burrow_start`、`emerge_start`、`emerge_finish`），在宿主已知时解析为局部句柄；缺失提供者或未导出该事件名时 fail-closed 拒绝。

| 钩子名 | 触发时机 |
| --- | --- |
| `on_fight_start` | 开战激活阶段（按 `start_phase` 位于预搜索前或预搜索后）向非行进存活单位派发。 |
| `on_unit_joined` | 行进单位抵达（携带 `from_travel: true`）、召唤入场或复活重入（`from_travel: false`）时派发。 |
| `on_timer_fired` | 由 `schedule_timer` 排程的确定性定时回调到期时在步首计时器队列阶段派发。 |
| `on_pre_step` | 单步阶段 3（步首快照之后、并行预搜索之前），按确定性单位更新序派发；若引发属性叠加变更则同步刷新步首射程快照。 |
| `on_post_move` | 单步阶段 4（移动控制之后、RVO 位置步进之前），逐单位派发。 |
| `on_damaged` | 宿主单位承受实际生命损耗（`> 0`）后即时派发，使同帧后续受击立即观察到状态迁移结果。 |
| `on_primary_hit` | 宿主单位主技能产生主命中（含敌方能量护盾吸收）后即时派发。 |
| `on_lethal_hit` | 宿主单位命中结算后按本次受击目标序列逐一派发，遇首个仍存活目标即中止遍历（按实时存活态判定：同次命中列表内被前序爆炸击杀的后续目标会顺次触发，而未列入本次主命中列表的二次爆炸击杀受 `allow_secondary: false` 阻断，不链式扩散）。 |
| `on_hit_target_killed` | 曾受宿主命中的目标单位在致命伤害落点（生命跌至 `0` 时）即时向仍存活的订阅宿主派发，使同一范围攻击中的后续目标立即观察到更新后的倍率叠加。 |
| `on_before_repair` | 弹道与拦截结算之后、行进抵达与自回复之前，按确定性更新序派发（用于定时隐身/掩护窗口倒计时）。 |
| `on_post_deployment_tick` | 行进抵达结算之后、死亡清理之前，按 `(team_id, position)` 确定性顺序派发（用于周期性自回复）。 |
| `on_post_terrain_tick` | 复活结算之后、地图水晶死亡清理之前，按确定性单位更新序派发（用于固定架设等倒计时与撤收状态机）。 |
| `on_deferred_death` | 行进抵达与后部署钩子之后、死亡单位 Buff 撤除之前，按 FIFO 死亡队列顺序派发（支持链式死亡爆炸依次入队，并自然受死亡时刻 EMP 状态压制）。 |
| `on_hit_target_died` | 曾受宿主命中的目标单位在阶段 6 死亡清理时，按 `(position, unit_id)` 序向仍存活的订阅宿主派发（可附带滚动时间窗与边缘距离守卫，并支持同目标死亡的回血份额均分）。 |
| `on_team_changed` | 宿主单位因控制光束转换阵营时即时派发（位于旧阵营迁移完成、写入 `unit_team_changed` 之前）。 |
| `on_post_hit_expiry_tick` | 死亡清理与命中历史过期之后、地图水晶碰撞之前，按确定性注册序派发（用于地下突袭等基于目标距离的受击减伤切换）。 |
| `on_post_collision_tick` | 死亡清理与地图水晶碰撞之后、晚回复之前，按确定性更新序派发（可配合 `odd_tick` 守卫实现隔帧清除地形等周期动作）。 |
| `on_late_healing_tick` | 死亡清理与地图水晶碰撞之后的晚回复阶段，按激活序派发（用于周期性范围治疗）。 |
| `on_death` | 单步阶段 6 死亡清理时派发，随后停用实例并撤除活跃行为叠加层；其中装备源且 `emp_policy: "explicit"` 的实例在死亡时仅撤除非数值叠加层、保留数值叠加层供在途弹道结算，并于单位复活重入（`initial` 态激活）时先原子撤除同源残留条目再写入新状态叠加层，确保不双倍叠加亦不残留泄漏。 |
| `on_fight_ending` | 单步阶段 10 正常收盘或超时强停时、终局攻速结算之前派发（用于收拢战中动态修正）。 |
| `on_fight_end` | 终局结算之后派发，用于取消未到期计时器、回退持久姿态并撤除全部残留活跃叠加层。 |
| `on_before_tech_apply` | EMP 恢复重新写入该科技源数值叠加层之前派发（供域切换同步修正器域）。 |
| `on_after_tech_remove` | EMP 压制撤除该科技源数值叠加层之后派发（供域切换回退修正器域）。 |
| `on_emp_disabled` | 单位科技进入 EMP 禁用态时向 `emp_policy: "explicit"` 实例即时派发。 |
| `on_emp_enabled` | 单位科技解除 EMP 禁用态时向 `emp_policy: "explicit"` 实例即时派发。 |
| `on_slot_pre_update` | 技能槽位每步更新前（主槽/炮台更新入口）派发（携带当前槽位标识），供装填倒计时等状态机与槽位时钟同步推进。 |
| `on_slot_start_check` | 同步起手门禁：在槽位进入起手判定（`may_start_attack`）时按槽位派发（与基础抢占/投送前置条件按逻辑与组合），仅当匹配迁移执行 `authorize_slot_start` 时放行。 |
| `on_slot_attack_started` | 技能槽位满足射程与射角并开始排程出手（进入前摇之前）时派发（携带当前槽位标识）。 |
| `on_slot_blow_committed` | 技能槽位提交有效攻击释放（每发连射弹道释放、横扫完结或非弹道/非横扫出手释放）时派发（携带当前槽位标识）。 |
| `on_slot_cycle_completed` | 技能槽位完成一次完整攻击周期（`perform_count` 递增）后、武器转向之前派发（携带当前槽位标识）。 |
| `on_slot_reset` | 技能槽位重置战中攻击数据（如退战或转阵营清理）时派发（携带当前槽位标识）。 |
| `on_slot_leave_idle` | 额外技能槽位由 `Idle` 迁出至活跃攻击态时派发（携带槽位标识与当前索敌序，供 `try_preempt` 抢占主槽并刷新锁定）。 |
| `on_slot_enter_idle` | 额外技能槽位迁回 `Idle`（含控制转阵营回闲）时派发，供 `release_preemption` 归还临时抢占租约。 |
| `on_preemptive_check` | 单步技能更新完毕、运动控制执行之前派发（用于生命阈值永久抢占切换）。 |

### 5. 守卫表达式（`guard`）

迁移的 `guard` 省略时等价于 `always`；所有复合守卫强制非空且最大嵌套深度上限为 `16`：

| `kind` | 字段 | 语义 |
| --- | --- | --- |
| `always` | 无 | 恒为真。 |
| `all` | `guards: Guard[]`（非空） | 逻辑与（短路求值）。 |
| `any` | `guards: Guard[]`（非空） | 逻辑或（短路求值）。 |
| `not` | `guard: Guard` | 逻辑非。 |
| `compare` | `left: Expr`、`op: "lt" \| "le" \| "eq" \| "ne" \| "ge" \| "gt"`、`right: Expr`、可选 `exact`（默认 `false`） | 比较两个同量纲表达式（`integer` / `boolean` 精确比较，`boolean` 仅支持 `eq`/`ne`；`timer`/`meters`/`rate` 默认按容差定点 `fpoint_*` 比较，`exact: true` 仅限 `timer` 并使用原始 Q32.32 精确比较）。 |
| `has_lock_target` | 无 | 单位当前持有已解析的锁定目标引用（含同步尚未清锁的锁定目标；清锁后为 `false`）。 |
| `lock_target_edge_distance` | `op: "lt" \| "le" \| "eq" \| "ne" \| "ge" \| "gt"`、`value`（米，`>= 0`） | 存在当前持有的锁定目标且双方边到边 Q32.32 距离按容差定点比较（`fpoint_*`）满足 `op`；无锁定目标时求值为 `false`。 |
| `counter` | `op: "lt" \| "le" \| "eq" \| "ne" \| "ge" \| "gt"`、`value`（整数） | 将实例整型计数器 `counter` 与 `value` 按 `op` 比较。 |
| `emp_disabled` | 无 | 该行为实例当前处于 EMP 压制状态。 |
| `bool_param` | `value`（布尔或 `boolean` 参数引用） | 仅用于行为模板：编译期直接折叠为常量真/假并裁剪死分支及其 `in_state` 绑定，便于模板按布尔开关复用同一状态机结构。 |
| `bool_literal` | `value`（布尔字面量） | 仅用于内联状态机：编译期直接折叠为常量真/假（与模板中的 `bool_param` 互补，模板与内联禁止混用）。 |
| `life_below_max` | 无 | 宿主单位存活且 `life < max_life`。 |
| `life_ratio` | `op`、`value`（倍率 `[0, 1]`） | 将宿主当前生命比例 `trunc((life << 32) / max_life)` 与 `value` 按容差定点比较（`fpoint_*`）求值。 |
| `in_state` | `machine: "movement"`、`state`（规范状态标识） | 只读查询宿主对应提供者机公开导出的状态谓词（例如潜地导出的 `"underground"`，仅覆盖活跃地下移动阶段）；模板编译期经 `bool_param` 常量折叠消除的死分支不参与宿主绑定，存活引用在宿主已知时严格校验并绑定为局部句柄。 |
| `odd_tick` | 无 | 当前逻辑步号为奇数（`step % 2 == 1`）时求值为真。 |
| `timer` | `slot: "primary" \| "delay"`（默认 `"primary"`）、`op`、`value`（秒）、`exact`（默认 `false`）、`after_step`（默认 `false`） | 读取指定计时器槽（`after_step: true` 时先预加一个逻辑步长 `LOGIC_DELTA_RAW`），按精确整数（`exact: true`）或容差定点（`exact: false`）与 `value` 比较。 |
| `hit_context` | `main_skill`（默认 `true`）、`extra_skill`（默认 `true`；二者不可同时为 `false`）、`allow_secondary`（默认 `true`）、可选 `max_window`（秒，`> 0`）、可选 `max_distance`（米，`>= 0`） | 校验 `on_lethal_hit` / `on_hit_target_died` 命中上下文的技能槽位来源、是否允许二次溅射链式触发、滚动时间窗与边到边距离。 |
| `slot_is` | `slot`（规范槽位标识） | 仅用于 8 个槽位生命周期钩子（`on_slot_*`），校验来源槽位标识是否等于 `slot`。 |
| `slot_reloading` | 无 | 仅允许用于 `on_slot_pre_update`，当当前更新槽位正处于 `SkillState::Reloading` 时求值为真（配合 `not` 可检测装填中途被外部转阵营等状态重置打断并重启装填倒计时）。 |
| `can_preempt` | 无 | 宿主单位当前未持有任何主槽抢占租约（`SkillManager::can_preempt`）。 |
| `has_permanent_preemption` | 无 | 宿主单位当前已处于永久主槽抢占态（`SkillManager::has_permanent_preemption`）。 |
| `main_at_rest` | 无 | 宿主单位主技能当前处于可被抢占的静止态（空闲、无活跃表演者且已完成至少一次出手，或后摇已结束）。 |
| `slot_target_in_range` | `slot`（规范槽位标识） | 宿主单位的 `slot` 槽位当前存在攻击目标且位于其有效射程内。 |
| `slot_enemies_in_radius` | `slot`（规范槽位标识）、`radius`（米，`> 0`）、`min_count`（正整数） | 宿主自身半径 `radius` 范围内符合 `slot` 目标域的存活敌方数量 `>= min_count`（供近身范围技起手判定）。 |
| `alive` | 无 | 宿主单位当前存活（`life > 0`）。 |
| `main_searcher_active` | 无 | 宿主单位主技能的索敌器当前处于激活状态。 |
| `has_target` | `target: "nearest" \| "attack" \| "lock"` | 指定槽位目标引用存在且可解析。 |
| `target_distance` | `target: "nearest" \| "attack" \| "lock"`、`metric: "edge2d" \| "signed_edge2d"`、`op`、`value`（米，`>= 0`）与 `to_main_range: true` 严格二选一 | 按容差定点比较宿主到指定目标的边到边距离（无目标时为 `false`）。 |
| `has_slot` | `slot`（规范槽位标识） | 宿主单位当前已挂载名为 `slot` 的技能槽位。 |
| `domain_is` | `domain: "base" \| "opposite"` | 宿主单位当前物理空间域等于其基础域或对立域。 |
| `has_enemy_in_main_range` | 无 | 宿主主技能有效射程内存在可攻击的敌方单位或非墙体建筑。 |
| `from_travel` | 无 | 当前 `on_unit_joined` 钩子由延迟侧翼抵达触发（召唤/复活为 `false`）。 |
| `combat_active` | 无 | 当前逻辑步仍处于常规交战期（尚未进入战终弹道排空阶段 `ending.stop_step.is_none()`）。 |

### 6. 可逆状态叠加层（`states.<state>.overlays[]`）

开战进入战斗时（`S(0)` 之前）为非行进存活单位自动激活 `initial` 状态叠加层；延迟到达（`travelling`）单位在存活抵达战场时激活：

| `type` | 字段与约束 | 语义与撤销 |
| --- | --- | --- |
| `rvo_team_radius` | `radius`（米，量化后 `> 0`）；单状态内至多声明 1 条 | 覆写该单位在同型 RVO 分组中的避障半径；撤除时自动回退至单位基础 `rvo.inner_radius`。若同一单位上两个行为实例同时持有活跃 `rvo_team_radius`，运行时显式 fail-closed 拒绝。 |
| `stat_modifiers` | 至少 1 项非零字段：`max_life_rate`、`armor_add`（`>= 0`）、`amplify_damage_rate`、`move_speed_add`、`move_speed_rate`、`damage_rate`、`attack_range_add`、`attack_range_rate`、`attack_interval_add`、`attack_interval_rate`、`splash_range_add`、`min_attack_range_add`、`projectile_speed_add`、`projectile_count_add`、`projectile_release_interval_add`、`projectile_scatter_radius_add`、`projectile_life_rate` | 以唯一实例来源标记（`OverlaySource::Behavior { unit_id, instance_index }`）写入单位/技能叠加层并重算衍生属性（含生命比例缩放与 RVO 最大移速同步）；离态/撤除时按同一来源全量移除并逐比特还原原属性。 |
| `visibility` | `visibility: "normal" \| "disappear" \| "stealth"`；单状态内至多声明 1 条 | 覆写宿主单位可见性（`"disappear"` 使单位隐形不可被索敌，`"stealth"` 同时免受直接伤害）；撤除时若仍等于所写可见性则精确恢复为 `"normal"`。同一单位上两个行为实例同时持有活跃 `visibility` 叠加层时运行时 fail-closed 拒绝。 |
| `scaled_stat_modifiers` | `damage_rate_per_counter`（非零倍率）、可选 `source`（`integer` 具名局部槽位；`.fsm` 源必填，同状态内来源须一致） | 按 `source` 槽位值（省略时回退至旧实例 `counter`）乘以 `damage_rate_per_counter` 向技能通道 `AttackDamage` 动态写入倍率加成，在对应计数变化时自动刷新并在离态或战终时全量撤除。 |
| `team_anchor` | 无；单状态内至多声明 1 条 | 将宿主实例登记为当前所属阵营的存活锚点；离态、死亡或战终时自动反注册，供 `collapse_team_if_last_anchor` 判定最后一个锚点失守。 |
| `motion_stop` | 无；单状态内至多声明 1 条 | 进入该状态时将宿主运动状态切换为 `MotionState::Stopped` 并清零期望移速；全部持有者离态/撤除时若仍为 `Stopped` 则恢复 `Idle`。 |
| `export_siege_elapsed` | 可选 `source`（`timer` 具名局部槽位；`.fsm` 源必填）；单状态内至多声明 1 条 | 活跃期间向 MCFR 单位快照 `siege_elapsed` 导出指定计时器槽位（省略时回退至旧主计时器 `timer_q32`；离态/撤除后导出 `null`）；同一单位上两个行为实例同时持有活跃 `export_siege_elapsed` 时运行时 fail-closed 拒绝。 |

### 7. 确定性状态动作（`states.<state>.on_enter[]` 与 `transitions[].actions[]`）

动作数组按声明顺序执行。入态动作 `on_enter` 在开战/延迟到达激活初始状态、EMP `reset` 恢复初始状态与每次跨状态迁入目标状态时运行；迁移附带动作 `transitions[].actions` 在切换状态之前执行：

| `kind` | 字段与约束 | 语义 |
| --- | --- | --- |
| `assign` | `variable`（已声明于 `variables` 的局部槽位）、`value: Expr`（量纲与 `variable` 一致） | 求值强类型表达式并写入对应具名局部槽位（`integer` 逐运算饱和至 `i32`，定点量纲饱和至 Q32.32；计时器前瞻 `{"next": "<timer>"}` 仅读取推进一步后的值而不改写原槽）。 |
| `set_counter` | `value`（整数） | 将 `counter` 设为 `value`。 |
| `set_counter_steps` | `duration`（秒，`>= 0`） | 按内核步长换算 `seconds_q32_to_steps(duration)` 将 `counter` 设为精确倒计时步数（零 Q32 累加漂移）。 |
| `add_counter` | `by`（整数） | 按饱和加法执行 `counter += by`。 |
| `spawn_temporary_shield` | `radius`（米，量化后 `> 0`）、`energy`（正整数或非空正整数 `integer_curve`，各项 `1..=i32::MAX`） | 在宿主当前 `(x, z)` 位置生成一个与宿主解耦的单回合临时友方能量护盾（`source_kind = spawned_temporary`、`round_policy = destroy_at_round_end`，按单位等级取 `energy` 并钳制于末项）并排队写入 `shield_created` 事件。 |
| `set_timer` | `slot: "primary" \| "delay"`（默认 `"primary"`）、`value`（秒） | 将指定计时器槽设为 `value`（Q32.32）。 |
| `advance_timer` | `slot: "primary" \| "delay"`（默认 `"primary"`） | 将指定计时器槽递增一个逻辑步长 `LOGIC_DELTA_RAW`。 |
| `heal_self` | `life_rate`（倍率，`[0, 1]`）、可选 `flat`（整数，`0..=i32::MAX`），二者至少一项 `> 0`；可选 `ignore_disable`（默认 `false`）；仅允许在 `on_post_deployment_tick` / `on_late_healing_tick` / `on_lethal_hit` / `on_hit_target_died` / `on_preemptive_check` / `on_slot_cycle_completed` 或提供者机事件迁移中声明 | 按 `trunc(max_life * life_rate) + flat`（`i128` 防溢出）回复宿主自身生命（上限至 `max_life`）；`ignore_disable: true` 时无视禁疗且不写入 `healing` 事件，否则未受禁疗且实际回复量 `> 0` 时写入 `healing` 事件。 |
| `heal_area` | `range`（米，量化后 `> 0`）、`flat_heal`（非负整数或非空 `integer_curve`，各项 `0..=i32::MAX`）、`max_life_rate`（倍率，`>= 0`；与 `flat_heal` 至少一项正）、`units_only`（须为 `true`，`false` 编译期 fail-closed 拒绝）、`include_air`、`include_enemies`；仅允许在 `on_post_deployment_tick` / `on_late_healing_tick` / `on_lethal_hit` / `on_hit_target_died` 或提供者机事件迁移中声明 | 按确定性目标搜索顺序遍历范围内合资格单位（边距离 `<= range`），跳过回复禁用目标，按 `trunc(max_life * max_life_rate) + flat_heal(level)` 治疗并写入 `healing` 事件。 |
| `recycle_wreckage_heal` | 无；仅允许在 `on_hit_target_died` 迁移中声明 | 将死亡目标最大生命按所有同时满足触发条件的回收实例数均分（下限 `1`），回复宿主生命并将 `healing` 事件紧接该目标 `unit_died` 之后输出。 |
| `detonate_target` | `damage_base`（正整数或非空正整数 `integer_curve`，各项 `1..=i32::MAX`，按攻击者等级查表并钳制于末项）、`range`（米，量化后 `> 0`）、`include_allies`、`scale_with_tower`；仅允许在 `on_lethal_hit` 迁移中声明 | 以被击杀目标坐标与所属空间域（`Domain(killed.domain)`）为中心，按 `damage_base(attacker_level)`（`scale_with_tower: true` 时仅叠加失塔减益攻击倍率修正，不叠加普通增伤）经统一伤害管线触发 `SecondarySplash` 范围爆炸。 |
| `detonate_self` | `damage_basis: "attack" \| "max_life" \| "current_life"`、`multiplier`（倍率，量化后 `> 0`）、`radius`（米，量化后 `> 0`）、`include_allies`；仅允许在 `on_deferred_death` 迁移中声明 | 以死亡宿主自身坐标为中心、有效半径 `round(radius) + collision_radius`，按 `trunc(basis * multiplier)` 经统一伤害管线（`Provider::Other`、`Reach::Targets(owner.attack.targets)`、可命中建筑与护盾）触发范围爆炸，并将爆炸击杀结果归入延迟死亡结算。 |
| `spawn_terrain` | `terrain: TerrainKind`（不含 `oil`，声明 `oil` 编译期 fail-closed 拒绝）、`radius`（米，量化后 `> 0`）、`life_time`（秒，量化后 `> 0`）与 `rounds`（**仅允许 `1`**，声明 `rounds != 1` 编译期 fail-closed 拒绝）严格二选一、可选 `remote_damage_reduction`（`[-1, 0]`，仅 `sandstorm` 允许非零）、可选 `buff: BuffSpec`（禁止 `stacking`、`on_death_summon` 与非零 `current_life_rate`）；仅允许在提供者机事件 / `on_death` / `on_deferred_death` 迁移中声明 | 在宿主当前 `(x, z)` 位置生成一块单回合圆形战场地形（登记于对应类型控制器并排队输出 `terrain_created` 事件）。 |
| `clear_terrain` | `radius`（米，量化后 `> 0`）、`add_collision_radius`（布尔，是否累加宿主碰撞半径）、`kinds: TerrainKind[]`（非空）；仅允许在 `on_post_collision_tick` 迁移中声明 | 以宿主当前 `(x, z)` 为中心，按 5 米网格裁剪有效半径内属于 `kinds` 的地形。保留未清除的格子，全部清空时移除地形并排队输出 `terrain_removed`（`grid_depleted`）。 |
| `collapse_team_if_last_anchor` | `reason: "dominion_core"`；仅允许在 `on_death` / `on_team_changed` 迁移中声明 | 反注册当前实例的 `team_anchor`；若该阵营已无任何剩余存活锚点，则按更新序令该阵营全部存活单位（含行进单位、无视个人护盾且不产生伤害事件）立即死亡并写入指定 `reason` 的 `unit_died` 事件。 |
| `authorize_slot_start` | 无；仅允许在 `on_slot_start_check` 迁移中声明 | 向当前同步起手门禁返回允许（`true`）。 |
| `try_preempt` | `slot`（规范槽位标识）、`mode: "transient" \| "permanent"`；仅允许在 `on_slot_leave_idle` / `on_slot_cycle_completed` / `on_preemptive_check` 迁移中声明 | 向宿主 `SkillManager` 申请指定槽位的主槽抢占租约；在 `on_slot_leave_idle` 中获得 `transient` 租约后同步刷新该槽位的锁定目标。 |
| `release_preemption` | `slot`（规范槽位标识）；仅允许在 `on_slot_enter_idle` 迁移中声明 | 归还由 `slot` 持有的 `transient` 主槽抢占租约并解锁主技能。 |
| `reset_slot` | `slot`（规范槽位标识）；仅允许在 `on_preemptive_check` / `on_slot_leave_idle` / `on_slot_enter_idle` / `on_slot_cycle_completed` / `on_timer_fired` / `on_fight_end` 迁移中声明 | 对 `slot` 执行一次 `lock -> unlock` 重置，清空陈旧目标并重置搜索计时。 |
| `set_motion_driver` | `slot`（规范槽位标识）；允许钩子同 `reset_slot` | 将宿主单位的运动驱动槽位（`motion_attacker`）切换至 `slot`。 |
| `enter_motion_idle` | 无；允许钩子同 `reset_slot` | 将宿主单位运动状态切换为空闲并清空运动目标。 |
| `apply_self_buff` | `buff: BuffSpec`（禁止 `stacking`、`on_death_summon` 与非零 `current_life_rate`）；仅允许在 `on_preemptive_check` 或提供者机事件迁移中声明 | 向宿主单位施加一条内联静态 `BuffSpec` 自身 Buff（经统一 `BuffSpec` 校验与编译期量化，不引入额外硬编码公式）。 |
| `machine_action` | `machine: "movement"`、`action`（规范动作标识）、可选 `params: Map<slug, scalar \| ParamRef>`（禁止 `integer_curve` 参数）；仅允许在同 `machine` 的提供者机事件迁移中声明 | 向宿主对应提供者机发出受控、有调用时机与参数类型约束的请求（例如潜地导出的 `scale_transition_time { rate }` 在 `emerge_start` 窗口内按 `1 + clamp(rate, -1, 0)` 缩放当次过渡与显形时长）；宿主已知时严格校验动作存在性、事件时机与参数签名。 |
| `schedule_timer` | `delay`（秒，`>= 0`）、可选 `allow_dead`（默认 `false`） | 在全局确定性计时器队列中为当前实例排程单次 `on_timer_fired` 回调（自动替代同实例未到期旧计时器）。 |
| `cancel_timers` | 无 | 取消当前实例的待触发定时回调。 |
| `lock_slot` | `slot`（规范槽位标识）；允许钩子同 `reset_slot` | 锁定指定技能槽位并清空其锁定目标与表演者。 |
| `unlock_slot` | `slot`（规范槽位标识）；允许钩子同 `reset_slot` | 解锁指定技能槽位至空闲并重置索敌计时（宿主已死亡或失活时静默跳过）。 |
| `begin_slot_reload` | `slot`（规范槽位标识）；仅允许在 `on_slot_pre_update` 迁移中声明 | 将指定技能槽位切换至 `Reloading` 状态（保留锁定目标并在 MCFR 投影为装填态）。 |
| `finish_slot_reload` | `slot`（规范槽位标识）；仅允许在 `on_slot_pre_update` 迁移中声明 | 将指定技能槽位从 `Reloading` 恢复至 `Idle` 以便继续攻击。 |
| `set_body_enabled` | `enabled`（布尔）；仅允许在 `on_preemptive_check` / `on_slot_cycle_completed` / `on_timer_fired` / `on_death` / `on_fight_end` 迁移中声明 | 启用或禁用独立炮塔/车体旋转（禁用时先将主武器朝向对齐车体朝向）。 |
| `set_physical_domain` | `domain: "base" \| "opposite"` | 将宿主物理空间域与高度放置域切换至基础域或对立域。 |
| `set_modifier_domain` | `domain: "base" \| "opposite"` | 将宿主域条件专精修正器域切换至基础域或对立域并刷新属性与攻速。 |
| `clear_command` | 无 | 清除宿主当前激活的航点移动指令。 |

### 8. 迁移规则（`transitions[]`）

每条迁移包含 `from`（`"*"` 通配符、单个状态标识或非空状态标识数组，数组中禁止混入 `"*"`）、`on`（钩子名）、可选 `guard`、可选 `actions[]` 与目标状态 `to`（须为已声明状态）。单次钩子派发对同一实例按声明序执行**至多一次**匹配迁移（单步确定性求值，天然杜绝同帧死循环；目标等于当前状态的自迁移按顺序执行 `actions`，保留现有叠加层不变且不重复执行 `on_enter`）。

---

## 规范形式

- 模板文件名、参数名、状态标识均使用规范蛇形标识（`snake_case`）；
- 所有十进制米、秒与倍率字段采用可读 JSON 十进制，编译期按 `trunc(v * 2^32)` 向零截断量化为 Q32.32，禁止写入原始 Q32 整数；
- `emp_policy` 等于默认 `"suspend"`、`start_phase` 等于默认 `"post_presearch"`、`params` / `overlays` / `transitions` 为空、`guard` 等于 `always` 时省略；
- 跨单位复用的状态机应抽离至 `rules/behaviors/<template>.fsm`，静态 RVO 分组能力通过 `{"type": "deployment_trait", "trait": "rvo_team_group"}` 与动态半径切换状态机正交组合；
- **原语扩展护栏**：
  - 禁止新增零参数单机制隐式动作——动作的数值、范围、目标或结算模式必须在 JSON 声明中显式参数化，不得将单一机制的私有公式隐匿于运行时上下文；
  - 产兵、召唤、复制与死亡分裂须统一复用正交的单位生成动作（按来源类别、落点模式与抵达时序参数化），禁止按单一科技拆分专属召唤动作；
  - 优先复用现有生命周期钩子，除非存在独立且不可合并的帧内确定性相位，否则禁止新增 `BehaviorHook`。

---

## 排除字段

- **旧版 `behaviors_v2` 能力、已移除动作键与单位内联 `behaviors[]`**：禁止在 `pack.yaml` 中声明 `"behaviors_v2"` 能力，禁止在 `rules/entities/units/<unit>.yaml` 顶层声明 `behaviors` 字段，禁止旧版 `{"machine": ...}` 模板格式与已更名的 `detonate_target.scale_with_modifiers`（已替换为 `scale_with_tower`）；
- **非封闭脚本与字符串反射路径**：禁止任意脚本语言、自由变量表及 `var:*` / `param:*` / `tech:*` / `source:*` / `q32:*` 反射表达式；
- **单场战斗运行时快照**：模板与效果仅表达静态规则，不承载单局临时计数器或实体数字 ID。

---

## 待决问题

无。
