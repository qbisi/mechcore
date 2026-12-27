# 声明式战斗状态机规范（`behaviors_v1`）

## 范围

本规范定义规则包中有限状态机（FSM）的 JSON 格式、参数绑定、事件投递、状态转换和动作结算。规则通过守卫决定何时转换，通过动作请求引擎执行效果。一次事件只向匹配的实例投递，事件种类决定可用的目标和数据。

[规则包规范](pack.md) 定义能力声明、文件发现、叠层合并和内容指纹。[单位规则](unit.md) 定义技能和单位基础属性。[仿真架构](../simulation/architecture.md) 定义战斗循环、属性通道与确定性约束。本文只规定状态机与这些系统交互时可观察的语义。

## 完整字段形态

行为文件是 JSON 对象。`schema_version` 为整数 `1`，省略时取 `1`。`machines` 为有序数组，省略时为空。枚举使用小写蛇形名称。下例绑定到含有 `brawler` 单位的规则包，每三次主技能释放生成一次护盾。

```json
{
  "schema_version": 1,
  "machines": [
    {
      "id": "periodic_shield",
      "bind": { "kind": "unit", "unit": "brawler" },
      "vars": { "count": 0 },
      "params": { "threshold": 3 },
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
            { "op": "create_shield", "radius_q32": 4294967296, "energy": 100 }
          ]
        }
      ]
    }
  ]
}
```

第一条转换省略 `to`，默认继续扫描。第三次释放时，第二条转换读到 `count = 3`，先扣除阈值，再创建半径一米的护盾。若第一条设置 `"stop": true`，第二条就收不到这次释放。

### 状态机 `machines[]`

| 字段 | 类型和约束 |
|---|---|
| `id` | 必填字符串，去除首尾空白后不得为空。同一行为集内唯一，也是叠层替换的键。 |
| `bind` | 必填对象，`kind` 和对应的来源字段见下表。 |
| `initial` | 必填字符串，引用一个已声明状态。 |
| `states` | 必填数组，1 至 32 个状态，名称在本机内唯一。 |
| `transitions` | 必填数组，按声明顺序匹配，允许为空。 |
| `vars` | 寄存器名到有符号 64 位整数初值的映射，默认空，最多 4 项。每个实例独立持有。 |
| `params` | 参数名到有符号 64 位整数常量的映射，默认空。 |
| `phase` | 接收 `tick` 的阶段，默认 `none`。 |
| `initial_order` | 开战时的注册顺序，默认 `unit_id`。 |
| `invert_air_targeting` | 布尔值，默认 `false`。仅科技绑定可开启。 |
| `export_elapsed_var` | 可选寄存器名，指定快照读取的计时值。 |

### 绑定与实例

| `bind.kind` | 必填字段 | 匹配规则 |
|---|---|---|
| `unit` | `unit` | 匹配单位标识。 |
| `tech` | `unit`、`tech` | 匹配指定单位已研究的指定科技。 |
| `tech_kind` | `effect_kind` | 匹配已研究科技的 `effect.kind`，取研究列表中第一个匹配项。 |
| `sources` | `tech_kind`、`equipment_kind` | 在科技与装备中选择一个来源。 |
| `skill_effect` | `effect` | 按已装备技能的效果匹配，`effect` 取 `explosion`。 |
| `slot` | `slot`（可选 `unit`） | 绑定持有指定 `slot_id` 技能槽的单位（声明 `unit` 时限定该单位）。 |
| `buff_source` | 无 | 每个装配的增益来源各自绑定，按来源顺序执行。 |

- 除按增益来源绑定外，每个单位与每台匹配的状态机最多绑定一个实例。首次注册时写入 `initial` 和寄存器初值，初始状态不自动执行进入效果。再次收到 `mid_join` 时沿用已有实例，重置逻辑由转换显式声明。
- `bind.kind = "sources"` 按 `tech_kind` 和 `equipment_kind` 收集本单位已研究的科技和适用的装备（包括组合装备子项）。每台状态机只选一个来源，装备优先，同一最高优先级出现不同来源时拒绝装配。装备胜出时，科技禁用不会暂停该实例，也不会撤销被覆盖科技的常驻属性。
- `bind.kind = "buff_source"` 在整个行为集中最多声明一次。科技、装备和二次伤害提供的每个增益来源各有一个实例，按装配顺序保留独立寄存器、启用标志和范围成员列表。同一增益编号的不同来源也分别计时。存在增益来源时必须提供此绑定。
- `bind.kind = "skill_effect"` 按技能自爆配置绑定：`explosion` 优先绑定主技能，否则绑定第一个含 `on_cast.self_destruct` 的副技能。`has_skill_effect` 检查配置，`bound_main_skill` 和 `skill_registered` 分别检查绑定槽位与死亡效果注册状态。技能绑定可读取 `skill:damage_basis`、`skill:multiplier_q32`、`skill:splash_q32` 与布尔值 `skill:friendly_fire`。
- `bind.kind = "slot"` 按宿主 `skill_slots` 中的 `slot_id` 绑定，用于驱动限次阈值触发、常驻血量接管等槽位状态机；每个 `initial_state = "gated"` 的槽位必须由恰好 1 台含 `slot_start_check` 转换的状态机绑定，每个 `scheduling = "fsm_controlled"` 或 `initial_state != "active"` 的槽位必须至少有 1 台匹配状态机。

### 状态 `states[]`

每个状态必须有字符串 `name`。其余字段可省略。进入状态时依次建立命中订阅、应用属性修正并刷新数据、写入可见性、处理运动停止。退出时解除订阅，撤销该状态机写入的属性修正并刷新数据。

| 字段 | 语义 |
|---|---|
| `overlays` | 属性修正数组，默认空。进入时求值，停留期间改变寄存器不会重算已写入的值。 |
| `refresh_life_on_enter`、`refresh_life_on_exit` | 布尔值，默认 `false`。在对应边界刷新生命数据。 |
| `visibility` | 可选，进入时写入 `normal`、`disappear` 或 `stealth`。 |
| `motion_stop` | 布尔值，默认 `false`。开启时进入状态即停止运动。 |
| `export_elapsed` | 布尔值，默认 `false`。开启且指定 `export_elapsed_var` 时导出寄存器值。多个实例满足条件时按注册顺序取首个。 |
| `hit_history` | 可选对象，必填 `window_q32`、`main`、`extra`，仅允许在非初始状态声明。 |

每项 `overlays[]` 都必须指定以下四个字段。

| 字段 | 取值 |
|---|---|
| `channel` | `unit` 或 `skill`。 |
| `stat` | `amplify_damage`、`damage`、`attack_range`、`max_life`、`move_speed`、`attack_interval`、`splash_range`、`projectile_speed`。 |
| `mode` | `rate` 为 Q32.32 比例修正，`value` 为对应属性的原始加值，`meters_q32` 将 Q32.32 米换算为毫米加值，`meters` 将整米标量换算为毫米加值。 |
| `value` | 数值表达式。零值不写入修正。 |

属性修正按状态机独立撤销。可见性和运动状态由动作或状态进入效果直接写入，按实际执行顺序以后写入的值为准。属性刷新等动作失败时，模拟返回错误，攻击事件也遵循此规则。

### 转换 `transitions[]`

| 字段 | 语义 |
|---|---|
| `on` | 必填事件名。 |
| `from` | 必填非空状态名数组。`"*"` 匹配全部状态。 |
| `guard` | 可选守卫对象，省略时条件成立。 |
| `actions` | 动作对象数组，默认空，依次执行。 |
| `to` | 可选目标状态名，省略时保持原状态。 |
| `stop` | 可选布尔值，控制命中后是否结束本实例对本次事件的扫描。 |

每次投递事件时，按 `transitions` 的声明顺序扫描一次。每条规则读取当时的状态和寄存器。状态变化时依次执行旧状态退出效果、转换动作和新状态进入效果。省略 `to` 或指向当前状态时只执行动作。`stop` 默认在指定 `to` 时为真，否则为假。命中且 `stop` 为真时结束本次扫描。

`stop` 不影响其他实例，也不撤回已登记的计时器或待结算效果。未命中的转换不执行动作，也不检查 `stop`。

## 数值与标志表达式

数值为有符号 64 位整数或下列字符串引用。Q32.32 字段使用原始整数，`4294967296` 表示 1。时间以秒、距离以米表示，字段明确指定整步、整米或其他单位时按该字段解释。

| 表达式 | 读取值 |
|---|---|
| `var:<name>`、`param:<name>` | 本实例的寄存器值、本机常量。 |
| `const:logic_delta_q32` | 每逻辑步时长的 Q32.32 值。 |
| `main_range_q32` | 当前主武器射程。 |
| `tech:<path>` | 绑定科技效果中的整数字段，嵌套键以点分隔。 |
| `steps(tech:<path>)` | 将科技字段的 Q32.32 秒数换算为非负整步，舍去不足一步的部分。 |
| `level(tech:<path>)` | 按持有者等级读取科技数组。 |
| `source:<path>` | `sources` 选出的科技或装备字段。 |
| `skill:damage_basis`、`skill:multiplier_q32`、`skill:splash_q32` | 绑定技能的伤害基数选择、倍率、溅射半径。 |
| `buff:delay_steps`、`buff:interval_steps` | 增益来源的初始延迟和重复间隔，单位为逻辑步。 |

标志表达式接受布尔字面量或 `tech:<path>` 布尔字段。技能绑定可在普通标志位置读取 `skill:friendly_fire`。`enabled`、`allow_dead`、`add_collision_floor` 等直接声明为布尔值的字段只接受字面量。

- `level(tech:<path>)` 引用绑定科技的非空整数数组，按所属单位当前等级从 1 开始索引，高于表长时取末项。缺失、空数组、非整数元素或在单位绑定中使用科技参数都会导致编译失败。
- `source:<path>` 从选中来源读取整数或单元素整数数组，仅供 `sources` 绑定使用。科技和装备的编号独立解析。`equipment_defaults` 补齐装备缺少的字段，`allowed_values` 限制字段可接受的整数。缺字段、类型错误、多元素数组、未引用的约束字段或非法取值都会导致编译失败。

## 事件与执行顺序

### 事件上下文与动作边界

实例持有者、事件来源和效果目标可以是不同单位。绑定决定实例读取哪份配置，事件决定本次可操作的对象。下表中受限的动作只能用于对应的事件。事件结束后，跨步保留的信息由寄存器、状态订阅、计时器或已登记的效果保存。

| 事件 | 本次可用的对象或数据 | 动作与执行时点 |
|---|---|---|
| `move_exit_started` | 持有者本次退出移动的过渡 | `reduce_move_exit_time` 修改本次过渡。 |
| `move_exit_finished` | 退出移动过渡结束时的持有者 | `create_terrain` 在恢复技能后生成科技地形。 |
| `before_death_explosions` | 死亡爆炸前的持有者 | `create_terrain` 在爆炸结算前生成科技地形。 |
| `lethal_hit` | 当前命中序列中符合归属条件的死亡单位 | `area_damage` 在继续扫描下一目标前结算。 |
| `recent_target_death` | 命中记录中的死亡单位 | `share_target_max_life` 登记申请，收齐该目标的申请后分组结算。 |
| `fatal_damage` | 外部伤害致死的持有者 | `queue_death_effect` 为本实例登记延迟效果。 |
| `skill_release` | 绑定的自爆技能槽位 | `self_destruct` 立即清零生命，保留当步移动并登记延迟效果。 |
| `slot_start_check` | 绑定技能槽位 | 同步起手授权检查，默认拒绝；仅执行 `authorize_slot_start` 时放行本次起手。 |
| `slot_leave_idle` | 离开空闲态的绑定额外槽 | `try_preempt`（`transient`）获取主槽抢占锁并重新搜索自身目标。 |
| `slot_enter_idle` | 回到空闲态的绑定额外槽 | `release_preemption` 释放本槽持有的临时抢占锁。 |
| `slot_blow_committed` | 通过攻击判定复查的绑定槽 | 攻击计数递增时投递一次，可用于递减/递增限次寄存器。 |
| `slot_cycle_completed` | 完成单次攻击循环的技能槽 | 任意槽位攻击循环结束（`perform_count` 递增）回到空闲检查点时按触发槽位投递给监听实例，支持 `event_slot_is`、`restore_life` 与永久接管动作。 |
| `preemptive_check` | 全部技能更新完毕、运动更新前的持有者 | 统一检查常驻血量或寄存器条件永久接管，支持 `restore_life` 与 `apply_self_buff`。 |
| `death_effect` | 持有者的最终位置及自爆前生命值 | `area_damage` 在死亡效果阶段结算。`create_terrain` 可读取科技或技能配置。 |
| `tick` | 持有者及本阶段允许的范围目标 | `heal_self` 限 `after_deployment` 或 `late_healing`，`heal_area` 限 `late_healing`。 |
| 增益事件 | 来源、命中单位、攻击者或持有者 | `apply_buff` 按[增益来源](#增益来源)规定的目标与时点写入。 |

### 注册和周期阶段

`initial_order` 控制每台状态机开战时的实例注册顺序。默认 `unit_id` 按单位编号升序，`team_position` 按阵营、初始 Z、初始 X、单位编号升序，`position_id` 按初始 Z、初始 X、单位编号升序，`position` 按初始 Z、初始 X、部署顺序升序，同序保持单位编号顺序。战中新增实例追加，已有实例再次入场保留原序。

| `phase` | `tick` 的投递时点和顺序 |
|---|---|
| `none` | 无周期投递。实例仍可接收匹配的其他事件。 |
| `tick_start` | 步首，按当前阵营、Z、X、单位编号和实例注册顺序。 |
| `after_deployment` | 行进到达后、生产线更新前，按注册时的阵营和激活顺序。 |
| `after_hit_expiry` | 命中记录过期后、建筑碰撞前，按注册顺序。 |
| `after_collisions` | 建筑碰撞后、`post_terrain` 前，按注册顺序。 |
| `post_terrain` | 地形清理后，按注册顺序逆序。 |
| `before_repair` | `post_terrain` 后、持续维修前，按注册顺序。 |
| `late_healing` | `before_repair` 后，按激活顺序。 |

`after_deployment` 和 `late_healing` 的激活队列跳过开战时行进中的单位。到达或战中生成时加入，死亡时移出，重生后重新加入。重复激活不重复注册，转阵营不改变已登记的顺序。`buff_tick` 有独立的来源顺序，见[增益来源](#增益来源)。

### 单位与技能事件

- `fight_start` 在开战注册时投递。`mid_join` 在到达、生成或重生激活时投递。`death` 在单位死亡清理中投递。`fight_ending` 在战斗结束清理地形后投递，早于 `fight_end`。
- `tech_disable` 和 `tech_enable` 通知受开关影响的科技实例。增益来源在增益提供者的开关位置接收这两个事件。科技禁用不会自动重置状态或寄存器。
- `before_tech_apply` 和 `after_tech_remove` 分别在恢复对应科技数值修正前、撤销后投递，只通知绑定该科技的实例。含 `set_modifier_domain` 的科技在恢复时先于普通科技处理，在撤销时最后处理。上述事件和条件属性动作仅用于科技绑定。
- 科技绑定可声明 `invert_air_targeting`（默认关闭）。若相反域所需的对空能力与主技能基础值不同，则反转主技能的对空能力。科技的 `extra_skill_effect` 为真时也反转独立额外技能的对空能力。这些修正随科技数值一起停用和恢复。
- `main_attack_started` 在主技能确定攻击间隔后、安排本次攻击前投递一次。此时写入的属性修正对本次攻击生效。它与每次释放后投递的 `main_attack_performed` 分开。`main_skill_reset` 在主技能退出战斗并释放锁定目标、重置攻击计数时投递。
- 技能成功执行后，按实例依次投递 `attack_performed`。主技能还向同一实例紧接着投递 `main_attack_performed`，额外技能只投递前者。
- `life_changed` 在扣血回调处理完受击增益后立即投递，早于命中统计阶段的 `damaged`。只有后者携带实际伤害量。
- `main_hit` 由主技能的主伤害回调按命中效果的注册顺序投递。每次回调只投递一次，不按命中目标数重复，也不要求扣除生命值。额外技能和二次伤害不投递此事件。声明 `extra_skill_effect` 为真的科技不能绑定依赖 `main_hit` 的状态机。可禁用科技受到压制时跳过此事件，已有的寄存器值保留。
- `lethal_hit` 绑定主技能生效、独立额外技能不生效的科技，按命中回调的注册顺序执行。主技能及继承其伤害修正的技能均可触发，包含二次伤害。可禁用科技受压制时跳过投递。按命中顺序跳过建筑，对已死亡且最后伤害来源为技能持有者的单位逐一投递。遇到存活单位或其他来源击杀的单位即结束本次扫描。每次投递完成后再检查下一目标，期间发生的伤害会影响判定。
- `move_enter_started` 在移动能力开始进入时投递。`move_exit_started` 在退出过渡的基础时长和显形延迟设定后投递，只有此事件允许使用 `reduce_move_exit_time`。动作将 `rate_q32` 限制在 [−1, 0]，把本次过渡的两项时间分别乘以 1 加上该值，不改写下次过渡的基础值。`move_exit_finished` 在退出过渡完成、恢复技能后投递。

### 计时器

- 每个实例最多持有一个计时器。`schedule_timer` 用必填的 `delay_q32` 数值表达式指定延迟秒数，替换原计时器，`cancel_timers` 取消待触发的计时器。延迟按逻辑步长向下取整，在计时器更新期间登记时扣除当前步，最终至少等待一步。零延迟、负延迟及不足一步的延迟均在下一步投递 `timer_fired`。调度本身不改变运动状态，回调中重新调度也不会在同一步再次触发。
- `schedule_timer.allow_dead` 默认为假，死亡单位跳过新计时器登记。为真时，死亡清理期间也可登记。已登记的回调不因单位死亡而自动取消，仍按触发时的状态匹配转换。

## 守卫与基础动作

守卫和动作都以 `op` 指定操作。下文按操作名列出参数。无参数时只写 `op`。守卫只读取数据，动作按执行时的数据求值。

### 组合与比较

- `all` 和 `any` 的 `guards` 为守卫数组，依次短路求值。空数组分别为真和假。`not` 对单个 `guard` 取反。
- `var_cmp` 将寄存器 `var` 与数值表达式 `rhs` 比较。`cmp` 可取 `eq`、`ne`、`gt`、`ge`、`lt`、`le` 或带定点容差的 `fpoint_gt`、`fpoint_ge`、`fpoint_lt`。定点零值容差为 43 个 Q32.32 原始单位。
- `tick_mod` 按从零开始的全局战斗步号判断 `step % period == offset`。`period` 为正整数，`offset` 为小于周期的非负整数。周期为 2、偏移为 1 时在第 2、4、6 步等触发，入场、重生或科技开关均不重置周期。`tech_enabled` 在单位未受科技禁用效果影响时成立。
- `fpoint_life_ratio_le` 仅对存活单位计算当前生命与最大生命之比，按 Q32.32 舍入后与 `ratio_q32` 表达式进行容差比较。`trunc_life_ratio_le` 使用截断整数除法 `(life << 32) / max_life` 与 `ratio_q32` 作 43 原始单位容差比较。`life_ratio_le` 的 `ratio_q32` 只接受整数字面量，使用精确交叉乘法。`var_cmp` 的 `fpoint_gt` 仅在左值大于右值且超出定点容差时成立。
- `can_preempt` 检查当前是否无主槽抢占持有者；`has_permanent_preemption` 检查是否已处于永久接管态；`main_at_rest` 检查主槽是否处于静止窗口（空闲、完成一击且 performer 空闲的等待态、或后摇末步）；`slot_target_in_range` 检查绑定槽是否存在有效攻击目标且位于射程内；`has_slot` 检查宿主是否解锁/挂载指定 `slot` 目标（`"bound"`、`"main"` 或宿主 `slot_id`，含传送延迟槽与并入主组槽）；`event_slot_is` 仅用于槽位事件（`attack_performed`、`main_attack_performed`、`slot_start_check`、`slot_leave_idle`、`slot_enter_idle`、`slot_blow_committed`、`slot_cycle_completed`），检查当前事件的触发槽位是否匹配指定 `slot` 目标；`flag_is_true` 对布尔或 `tech:<path>` 标志求值。

### 单位与空间查询

- `alive`、`invincible`、`below_max_life` 分别检查存活、无敌和当前生命低于当前上限。`is_travelling` 和 `not_travelling` 检查是否在行进中。`underground` 仅在完成潜入后到开始出土前成立。
- `damage_gt_zero` 检查事件携带的实际伤害量是否为正。`main_searcher_active` 检查主技能搜敌器是否脱离空闲。`has_enemy_in_main_range` 按主武器目标域和射程查找敌方目标，排除阻挡用的构造物。
- `has_target` 检查主技能是否保存 `nearest`（最近目标）或 `attack`（槽位 0 的攻击目标）。`distance_cmp` 对指定目标的二维边缘距离与 `rhs` 作 Q32.32 比较，目标缺失或无法读取时返回假。两种守卫都要求单一主搜敌器，注册时拒绝分组主技能。
- `edge2d` 沿用搜敌距离，扣除双方碰撞半径后下限为零。`signed_edge2d` 用高度差为零的三维长度扣除双方碰撞半径，保留负值。`main_range_q32` 读取当前主武器射程。`fpoint_lt` 要求左值严格小于右值且超出定点容差。

### 写入与物理域

- `set_var`、`add_var`、`sub_var` 对 `var` 指定的寄存器写入、累加或扣减 `value` 表达式。加减超出整数范围时饱和到对应边界。
- `refresh_life` 刷新生命数据。`enter_motion_idle` 让存活单位进入空闲运动状态。
- `set_visibility` 和 `conceal` 的 `visibility` 取 `normal`、`disappear` 或 `stealth`。`conceal` 按 `normal`、`disappear`、`stealth`、`hide` 的顺序只提高隐蔽程度，保留已有的更高隐蔽状态。`set_visibility` 直接覆盖当前可见性。
- `physical_domain_is` 判断当前物理域。`set_physical_domain` 切换物理域并同步放置高度层，`set_modifier_domain` 独立切换域条件属性，按修正顺序更新生命上限、当前生命及技能数据。`domain` 的 `base` 指单位基础域，`opposite` 指基础域的相反域（地面或空中），重复设置同一域不产生切换。
- 槽位与抢占控制动作：
  - `authorize_slot_start` 仅用于 `slot_start_check`，批准本次起手。
  - `try_preempt` 按 `kind`（`transient` 或 `permanent`）向主槽抢占仲裁申请锁；`transient` 仅用于 `slot_leave_idle`，获取成功后刷新绑定槽锁定目标；`permanent` 可覆盖运行中的临时抢占并永久锁主槽。
  - `release_preemption` 仅释放绑定槽当前持有的临时抢占锁，不解除他人锁或永久接管锁。
  - `lock_slot`、`unlock_slot`、`reset_slot` 与 `set_motion_driver` 接受 `slot` 目标（`"bound"`、`"main"` 或显式宿主 `slot_id`，如 `"dual_wield"`；目标槽未在当前单位解锁时安全忽略）。
  - `clear_command` 清除单位当前路径指令；`set_body_enabled` 启用或禁用独立炮塔旋转（禁用时记录当前车身朝向）。
  - `restore_life` 仅用于 `slot_cycle_completed` 或 `preemptive_check`，按 `max_life * max_life_rate_q32` 恢复生命，`ignore_disable` 为真时绕过禁疗且不输出治疗事件。
  - `apply_self_buff` 仅用于 `slot_cycle_completed` 或 `preemptive_check`，向持有者自身写入内联声明的 `buff`（含 `id`、`duration_q32`、`step_q32`、`invincible`、`move_speed_value` 等确定性 Q32.32/整数字段）。

## 增益来源

`buff_source` 使用 `phase = "none"`，禁止声明 `hit_history` 或 `export_elapsed_var`。实例在增益提供者的生命周期边界接收 `fight_start`、`mid_join`、`death`、`tech_enable` 和 `tech_disable`，并按来源的触发类型接收下表中的专属事件。

`apply_buff` 必须指定 `target`。事件与目标不匹配时拒绝编译。周期事件执行时还要检查来源的实际选择方式。

| 事件 | `buff_trigger_is.trigger` | `apply_buff.target` | 选择和结算 |
|---|---|---|---|
| `buff_tick` | `all` | `configured` | 按配置选择自身或范围内的单位。 |
| `buff_tick` | `around` | `members` | 移除离开范围的成员，保留其余成员的相对顺序，再按搜索顺序追加新成员，向整个列表施加增益。 |
| `buff_hit` | `hit` | `hit_units` | 按命中顺序处理单位，跳过建筑。瞄准或锁定地面目标时可生成附带地形。 |
| `buff_counter` | `be_hit` | `attacker` 或 `deferred_attacker` | 对存活的攻击单位立即写入，或在该单位的增益更新末尾按入队顺序写入。 |
| `buff_damaged` | `damaged` | `owner` | 在扣血回调中向持有者写入。 |

周期来源在步首状态机之后、战场技能之前，按原阵营、单位编号和来源顺序接收 `buff_tick`。计时来源可读取 `buff:delay_steps` 和 `buff:interval_steps`。`buff_repeats` 检查计时间隔是否超出定点零值容差。先累加再扣除阈值可保留余量。

- `buff_trigger_is` 的 `trigger` 取上表中的触发类型。`buff_disables_technology` 读取增益是否禁用目标科技，`buff_switchable` 检查来源是否受持有者科技开关影响。
- `buff_unit_owned` 检查来源是否绑定原编队，`original_team` 检查持有者是否属于原阵营。
- 来源初始启用。`set_buff_enabled` 写入布尔字段 `enabled`，`buff_enabled` 查询该标志。开关保留计时和成员，是否跳过动作或重置寄存器由转换指定。

## 命中记录与生命结算

### 命中订阅

- 非初始状态可声明 `hit_history`。进入该状态时读取 `window_q32`（秒，向下取整为逻辑步，至少一步）和技能范围 `main`、`extra`（布尔值或科技布尔字段，至少一个为真）。主伤害和二次伤害回调都按技能属性作用域记录单位目标，跳过建筑和忽略装备的额外技能。重复命中刷新该目标的剩余步数。退出状态移除订阅及其全部记录，再次进入时按激活顺序追加。
- 每个单位死亡时，先清理召唤物属性，再按订阅顺序向仍有该目标记录的实例投递 `recent_target_death`。无需持有者打出最后一击。全部死亡处理完毕后，剩余步数减一并清除到期记录。事件可以切换状态或设置寄存器，配合治疗阶段的 `tick` 和 `heal_self` 实现持续回血。
- `share_target_max_life` 仅用于 `recent_target_death`，每次投递每实例至多申请一次。申请消耗对应命中记录，再按死亡单位等级读取 `radius_m_by_level` 指向的 `tech:<path>` 非空整数米数组，超出表长取末项。二维距离在范围内的申请者按状态机分组，平分死亡单位的最大生命，向下取整后以 `minimum` 为每人下限。按订阅顺序结算禁疗和生命上限，剩余份额不再分配。净治疗立刻生效，事件跟在目标死亡及其增益清除事件后。

### 治疗

- `heal_self` 仅允许在 `after_deployment` 或 `late_healing` 的 `tick` 使用，接受 `flat` 和 `max_life_rate_q32`，与范围治疗共用生命结算。前者在生产线更新前输出治疗事件，后者在死亡与建筑摧毁事件后输出。
- `heal_area` 仅允许在 `late_healing` 的 `tick` 使用。以来源为圆心按目标检索顺序治疗范围内的友方单位，`radius_q32` 为 Q32.32 米，计入目标半径。`include_air` 允许空中目标，`include_enemies` 允许敌方目标，`units_only` 必须为真。三个标志接受布尔字面量或 `tech:<path>` 布尔字段，绑定时拒绝非布尔值和建筑治疗。
- 范围治疗中每个目标的治疗量为整数 `flat` 加上最大生命乘以 `max_life_rate_q32`，按 Q32.32 合计后截去小数。三项数值参数均接受值表达式，要求非负。治疗受禁疗和最大生命限制，当步生效，仅正净增量生成事件，在同一步的死亡与建筑摧毁事件后输出。

## 死亡与范围伤害

- `fatal_damage` 在外部致死时投递，`queue_death_effect` 让当前实例按死亡顺序接收 `death_effect`。`invincible` 和 `tech_enabled` 可用于入队判定，执行时重新检查守卫以反映致命命中的后续效果。结算引发的新死亡追加到本步队尾。
- `before_death_explosions` 按本步死亡顺序在死亡爆炸前投递。`death` 在爆炸、召唤和重生处理后投递。`death_effects_active` 要求死亡效果已激活、单位不在行进中且科技未被禁用。
- 自爆技能释放时向对应槽位投递 `skill_release`。`self_destruct` 保存剩余生命、清零生命并将当前实例入队，保留当步移动。

`area_damage` 必须提供 `damage`、`radius_q32`、`include_allies`、`scale_with_tower`、`chain`。事件决定中心、阵营、目标域和结算方式。

- `area_damage` 用于 `lethal_hit` 时，在当前目标的位置和物理域立即结算范围伤害。`damage` 为非负整数表达式，等级参数按持有者等级读取。`radius_q32` 为 Q32.32 米的字面量或科技标量，必须对应非负整数毫米。`include_allies` 控制友伤，`scale_with_tower` 控制塔被摧毁后的攻击力修正，`chain` 控制连锁，三者均接受布尔值或科技布尔字段。伤害归属技能持有者，经过护盾和建筑结算，不重复派发技能命中回调。死亡与建筑摧毁按发生顺序并入原命中的结果。
- 启用 `chain` 时，按每次范围伤害的命中顺序跳过建筑，遇到存活单位或未被本次范围伤害击杀的单位即停止选取。对选中的单位逐个重复该范围动作，按深度优先顺序结算。
- `area_damage` 用于 `death_effect` 时，以持有者最终位置为中心，按原阵营和绑定技能的目标域结算，科技使用主技能目标域。半径除固定值外还可取等级半径或技能溅射半径，换算为毫米后加碰撞半径。`damage` 可用整数或 `{basis, multiplier_q32}`，其中 `basis` 限常量、来源标量或 `skill:damage_basis`，值 0、1、2 依次取攻击力、生命上限、自爆前剩余生命（外部致死取零），与 Q32.32 倍率相乘后取整。`chain` 和 `scale_with_tower` 须显式为 `false`。

## 地形与护盾

- `clear_terrain` 以单位当前位置为圆心，清除双方匹配类型的地形格。`radius_m` 为整米值表达式，`add_collision_floor` 默认为假，为真时加上单位碰撞半径的整米部分。最终半径须在 0 至 2147483647 米之间。动作可直接使用字面量 0。通过 `tech:<path>` 取值时，科技序列化省略的零值字段按缺失处理。
- `clear_terrain.kinds` 通过 `tech:<path>` 引用非空整数数组，按声明顺序处理。0、1、2、3、5 分别表示火、油、雾、酸、沙雾，加载时拒绝未知类型。
- `create_terrain` 必须指定 `source` 与 `position`。事件投递时固定持有者的对象引用、阵营和三维坐标，同一次投递中的动作共用这份快照。`owner` 保留单位高度，`owner_ground` 只将高度设为零。地形归属快照中的阵营，并记录来源单位。
- 科技地形按阵营和单位区分提供者。支持 `move_exit_finished`、`before_death_explosions` 和 `death_effect`。加载时拒绝缺失的必需字段、类型错误及不支持的增益。
  - `tech:<path>` 引用包含半径 `range`（整米）、持续回合数 `rounds` 和 `buff` 的酸液对象，按回合持续，无秒数倒计时。
  - 保留来源 `tech:range_item` 仅用于 `move_exit_finished`，直接读取科技效果的平铺字段。要求 `range_item_move_type = 1`、`range_item_time = 3`。半径 `range_item_range`（米）和寿命 `range_item_life_time`（秒）为非负 Q32.32 值，零值经目录序列化省略时视为缺失。沙雾只在本回合有效。有 `buff` 时按增益持续步数减一的周期施加，周期至少一步。否则直接采用 `fog_attack_range_rate`。两种情况均读取 `reduce_damage_from_remote`，两项比率缺省为零。
- `skill:terrain` 只允许绑定技能的 `death_effect` 使用。读取绑定的额外技能所配置的火焰地形，未配置时跳过。相同技能编号跨单位和阵营共享提供者。
- `create_shield` 在单位当前位置为其当前阵营创建独立的临时战场护盾，记录来源单位。`radius_q32` 以 Q32.32 米表示，`energy` 为整数，二者均接受值表达式。已生成的护盾不随来源科技停用或来源单位死亡而移除。

## 规范形式

行为文件显式写出 `schema_version` 和 `machines`。`id` 在包内稳定且唯一。用数组表达有序的状态机、转换、动作和属性修正，用对象表达按名称查找的寄存器与参数。省略可选字段时按上文默认值解释。转换按数组顺序扫描，序列化时必须保留这一顺序。

## 排除字段

行为文件只声明静态规则。实例编号、寄存器现值、命中记录、范围成员、计时器句柄和等待结算的事件属于单场战斗，不写入行为文件。事件名称、守卫、动作和取值表达式采用封闭集合，不接受脚本、任意对象路径或自定义回调。

## 校验与拒绝条件

- **行为集校验**拒绝未知版本、重复标识、越界的状态或寄存器数量、悬空引用和不匹配的绑定、事件或动作。`recent_target_death` 的 `from` 至少覆盖一个订阅命中记录的状态。
- **来源绑定**按合并后的规则目录解析引用。具体单位和科技必须存在，匹配来源的字段必须满足类型、单位和取值限制。
- **战斗执行**按实际单位和事件检查动态条件。缺少必需的来源绑定、目标类型与来源配置不兼容或属性刷新失败时返回错误。守卫条件不成立只跳过本条转换。

## 待决问题

无。
