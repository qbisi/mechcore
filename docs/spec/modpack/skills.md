# 技能槽位与统一效果规范（Skills & Effects）

## 范围

本契约定义 [`ModPack` v2](pack.md) 中两套相互配合的战斗声明 Schema：

1. **声明式武器与槽位挂载（`main_weapon` / `technologies.<id>.weapon` / `skill_slots`）**：单位（`rules/entities/units/<unit>.json`）与防御建筑（`rules/entities/structures/<structure>.json`）通过扁平化的 `main_weapon`、`technologies.<id>.weapon` 与可选显式 `skill_slots` 声明武器挂点拓扑、组协作策略、调度策略与投射管线；编译期展开为统一的规范 `skill_slots` 表，不再维护独立顶层 `skills.json` 分片。
2. **统一效果原语（`effects: Effect[]`）与共享结构**：单位科技、装备、专精、设施行动与设施升级共享同一套正交的 `Effect` 联合类型与共享结构（`UnitFilter`、`BuffSpec`、`TerrainKind`），彻底取代旧版按内部类名切分的 `effect.kind` 结构。

与相邻契约的职责边界：

- [`pack.md`](pack.md)：定义 `ModPack` v2 目录树、通用十进制向零截断量化规则、叠层合并与内容指纹；
- [`unit.md`](unit.md)：定义单位、建筑与装置的底盘、编队、经济与宿主文件布局；
- [`fsm.md`](fsm.md)：定义编译期类型化行为模板（`rules/behaviors/*.json`）与 L3 声明式战斗状态机（`Effect::Behavior`）契约；
- [`architecture.md`](../simulation/architecture.md)：定义单步阶段顺序、三通道属性求值、队伍随机流、抢占仲裁、伤害回调与死亡清理总顺序；
- [`mcfr.md`](../mcfr/mcfr.md) 与 [`timeline.md`](../engine/timeline.md)：定义技能槽位与效果在录制与前端时间轴中的投影口径。

---

## 完整字段形态

### 共享结构定义

以下 3 项共享结构在技能副作用、统一 `Effect[]`、战术技能（`powers.json`）与装置间复用：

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

统一技能附带增益、战场技能增益与装置增益，全部时间与倍率采用可读十进制，以 `slug` 标识增益身份（零数字 `id`）：

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `slug` | `string` | 必填 | 整包唯一增益语义标识（用于叠加去重、免疫匹配、易主保留与录制 `buff_id` 映射）。 |
| `duration` | 小数（秒） \| `"permanent"` | 必填 | 持续时间，`>= 0` 或 `"permanent"`（持续至显式清除/EMP/死亡）。 |
| `step_time` | 小数（秒） | `0` | 周期跳动间隔，`>= 0`；`0` 表示非周期。 |
| `debuff` | `bool` | `false` | 是否标记为减益（受无敌/净化规则影响）。 |
| `invincible` | `bool` | `false` | 是否免疫减益。 |
| `disable_technology` | `bool` | `false` | 是否施加科技禁用（EMP 压制）。 |
| `disable_recover` | `bool` | `false` | 是否禁止生命回复。 |
| `clear_on_emp` | `bool` | `false` | 宿主科技被禁用时是否清除该自施增益。 |
| `exclude_units` | `string[]` | `[]` | 排除作用的单位 `slug` 列表。 |
| `damage_rate`、`amplify_damage_rate`、`max_life_rate`、`life_change_rate`、`current_life_rate` | 小数（倍率） | `0` | 伤害、易伤、最大生命、周期生命变化与一次性当前生命比例修正。 |
| `move_speed_rate`、`move_speed_value` | 小数（倍率 / 米/秒） | `0` | 移速比例与物理加值修正。 |
| `attack_range_value`、`attack_range_rate`、`extra_attack_range_rate` | 小数（米 / 倍率） | `0` | 主/副技能射程加值与比例修正。 |
| `stacking` | `{ condition?, condition_param?, max_stacks?, reset_condition? }` | 省略 | 叠层配置（对象存在即启用叠层）：`condition` 取 `"periodic_step"` \| `"distance_moved"`，`reset_condition` 取 `"on_projectile_hit"`。 |
| `on_death_summon` | `{ unit: "self" \| string }` | 省略 | 携带该增益的目标死亡时触发的衍生单位召唤。 |

#### 3. `TerrainKind`（战场地形种类）

用于 `powers.json` 与技能 `spawn_terrain` 的闭合地形枚举，取值为 `"fire"` \| `"oil"` \| `"fog"` \| `"acid"` \| `"sandstorm"`。

---

### 声明式武器（`main_weapon`、`technologies.<id>.weapon` 与 `skill_slots`）

单位与防御建筑通过扁平作者语法声明武器，加载期静态展开为宿主内唯一键映射的规范槽位表（禁止重复定义同一槽位）：

- **`main_weapon`**：固定绑定槽位 `"main"`、主角色（`scheduling = "primary"`）、`order = 0`、`unlock = "always"`；普通主炮 `mounts` 省略时默认 `[0]`（允许显式 `[]`），不得使用 `main_plus` 射程或自引用 `"timing": "main"` / `"delivery": "main"`。
- **`technologies.<tech_slug>.weapon`**：默认绑定同名槽位 `<tech_slug>`、由该科技解锁并继承其 `emp_immune`，默认 `scheduling = "independent"`；若单位仅有 1 门副武器则 `order` 默认 `10`，存在多门副武器时全部副槽必须显式声明 `order`（与本局研发顺序无关）。
- **`skill_slots`**（可选对象，禁止数组）：用于常驻副武器、异名槽或单科技多槽显式挂载，与 `main_weapon` / `technologies.<id>.weapon` 共享同一套扁平武器字段；若省略 `main_weapon`，则 `skill_slots` 中必须包含键为 `"main"` 的 `primary` 槽位。单位有且仅有 1 个主槽 `"main"`，防御建筑至多 1 个主槽 `"main"` 且无副槽。

#### 武器槽位与扁平字段

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `order` | `i32` | 主槽 `0`；单副槽 `10`；多副槽必填 | 同宿主内全序键（不得重复），决定单步更新分段、初始间隔抽样顺序、同阶段抢占决胜与 MCFR 槽位投影顺序。 |
| `unlock` | `"always"` \| `{ "tech": "<tech_slug>" }` | `"always"`（科技内联武器固定绑定所属科技） | 装配条件；主槽固定为 `"always"`。 |
| `scheduling` | `"primary"` \| `"independent"` \| `"join_group"` \| `"transient_preemptive"` \| `"fsm_controlled"` | 主槽 `"primary"`；副槽 `"independent"` | 跨槽宏观调度策略（全字符串枚举）；`join_group` 与 `transient_preemptive` 固定绑定唯一主槽 `"main"`。 |
| `initially_locked` | `bool` | `false` | 副槽开战是否处于锁定态（由 FSM 解锁）；主槽与 `join_group` 不得为 `true`。 |
| `deferred_on_travel` | `bool` | `false` | 仅对非 `join_group` 副槽在宿主传送/行进期间延迟注册。 |
| `mounts` | `i32[]` \| `MountTopology` | `main_weapon` 默认 `[0]`；其余必填 | 物理炮口挂点：数组 `[0]`、`[0, 3]`、`[]` 简写展开为 `layout: "single"`；复杂拓扑使用对象 `{ layout ("single" \| "group" \| "standalone"), indices, per_skill?, fusillade?, allow_same_target?, mount ("default" \| "mech_body")?, rotation_speed?, fixed_to_body?, arcs?, default_rotation_search? }`。 |
| `group` | `{ firing, targeting }` | `layout == "group"` 时由 `fusillade`/`allow_same_target` 推导 | 正交炮组协作策略：`firing` 取 `"each"`、`"fusillade"` 或 `{ "kind": "alternating", "fire_delay": f64 }`；`targeting` 取 `{ "kind": "spread", "allow_same_target": bool }` 或 `{ "kind": "around_main_target", "search_range": f64 }`。 |
| `modifier_group` | `"main"` \| `"extra"` \| `"isolated"` | 主槽与 `join_group` 默认 `"main"`；其余默认 `"extra"` | 直接属性修正分组，由效果的 `skill_scope` 路由；独立于 `rate_of_main`、`main_plus` 与 `timing`/`delivery` 复用。 |
| `policy` | `{ modifiers? }` | 按角色默认 | 可选非属性回调/伤害规则路由覆写（`"main"` \| `"main_corrected"` \| `"main_corrected_shared"` \| `"extra"` \| `"isolated"` 或稀疏覆写对象）。 |
| `targets`、`range`、`attack_half_angle` | `string` / `f64 \| { "main_plus": f64 }` / `f64` | 非 `join_group` 必填 | `targets` 为 `"ground"` \| `"air"` \| `"both"` \| `"none"`；`range` 为单一射程来源（副槽与 `join_group` 可写 `{"main_plus": N}`）；`join_group` 仅可写 `range`（`main_plus`）与 `attack_half_angle` 覆写新增成员，禁止重复声明整份技能。 |
| `min_range`、`melee`、`crosses_shields`、`extra_shield_range`、`lock_target`、`quick_switch_target` | 数值 / 布尔 | `lock_target` 与 `quick_switch_target` 默认 `true`，其余默认 `0`/`false` | 沿用独立瞄准与近战/穿盾属性；四种 `lock_target` × `quick_switch_target` 组合相互独立。 |
| `timing` | `AttackTiming` \| `"main"` | 非 `join_group` 必填 | 六项节拍字段 `{ interval?, interval_offset?, prepare?, attack_point?, backswing?, cooling? }`（均默认 `0`；非 `gate_production`/非自爆技能须 `interval > 0`）；副槽可写 `"main"` 编译期静态复制主武器时序（运行时独立计时与计数，禁止主槽自引用）。 |
| `delivery` | `"instant"` \| `"laser"` \| `DeliveryObject` \| `"main"` | 非 `join_group` 必填 | 投送机制（副槽可写 `"main"` 编译期静态复制主武器投送，**不复制** `damage_multipliers`，禁止主槽自引用）：<br>- `"instant"`：瞬发结算，配合 `origin`/`splash_radius`/`wave`；<br>- `"laser"`：递增激光（要求武器层非空 `damage_multipliers` 与 `on_hit` 伤害）；<br>- `projectile`：`speed`（必填）及可选 `count`（默认 `1`）、`release_interval`、`target_offset_radius`、`evenly_allocate_targets`、`extra_search_range`、`pre_flight_height`、`simulated_motion`、`interceptible`、`max_life`、`projectile_strength`（默认 `3`）；<br>- `control_beam`：`keeps_buffs: string[]`（易主保留的增益 `slug` 列表，预热曲线写在武器层 `damage_multipliers`）；<br>- `sweep`（仅主槽）：`perpendicular`、`length`、`width`、`sweeps`、`damage_times`、`damage_interval`、`damage_delay`、`hit_caps`；<br>- `gate_production`（须 `transient_preemptive`）：`line: { unit, level, max_batch, max_alive, per_time, interval, appear, frame, offsets }`。 |
| `damage_multipliers` | `f64[]` | `[]` | 武器层逐击倍率表（各项有限 `> 0`），按攻击成员本轮 0 基 `attack_count` 索引并钳制于末项；提交攻击时捕获序号，穿过待发队列、弹体飞行、护盾吸收与溅射路径。 |
| `origin`、`splash_radius`、`windup_interrupt`、`retained_reaches_stealth`、`shield_blocks_center`、`wave` | 扁平命中几何字段 | `origin: "target"`、`splash_radius: 0`、`windup_interrupt: "target_and_angle"`、`shield_blocks_center: true` | 去掉 `impact` 外壳，直接平铺于武器对象；`wave: { interval, step_radius }` 仅限 `instant` 且 `splash_radius > 0`。 |
| `damage`、`on_hit`、`on_cast` | 简写 / 有序效果数组 | 省略为空 | `damage` 为单条纯伤害简写：整数（`flat`，显式 `0` 区别于省略）、整数数组（`by_level`）或 `{ "rate_of_main": R }`；与 `on_hit` 严格互斥。组合效果、护盾覆写（`shield_override`）或点油（`ignites_oil`）使用完整有序 `on_hit` / `on_cast` 数组（含 `damage`、`apply_buff`、`spawn_terrain`、`self_destruct`）。 |

> 弹匣装填（`magazine_reload` 模板）与空间起手条件（`slot_enemies_in_radius` 守卫）均已迁移至 L3 行为状态机（见 [`fsm.md`](fsm.md)），武器层不再包含 `cadence`、`magazine` 或 `gate`。

#### 防御建筑宿主约束

防御建筑可通过 `main_weapon`（或 `skill_slots.main`）声明至多 1 个主槽 `"main"`，须满足：`unlock = "always"`、`initially_locked = false`、`deferred_on_travel = false`、`mounts.layout ∈ {"single", "standalone"}` 且 `indices.len() == 1 && effective_per_skill == 1`、`delivery.type == "projectile"` 且单发无散布无起飞高度、节拍前后摇均为 `0`，不含 `wave` / `self_destruct` / `gate_production`；防御建筑可通过顶层 `behaviors[]` 挂载装填等行为模板（如 `magazine_reload`）。

---

### 统一效果原语（`effects`）

单位科技、装备、专精、设施行动与设施升级均通过有序数组 `effects: Effect[]` 组合声明战斗与部署规则。该联合类型按洁净室原则严格收敛为已具备明确仿真语义的闭合原语集（新增战斗子系统时按需扩展，禁止保留无执行体的占位变体）。

| `type` | 核心字段与语义 |
| --- | --- |
| `stat_modifiers` | 纯数值属性修正（支持单值或按 Lv1..Lv9 索引的数组）；可选 `scope: "self" \| "other_allies"`（搭配 `exclude_equipment` 实现友军光环排除）、`skill_scope: "main" \| "all_skills" \| "extra"` 与 `condition: { "kind": "unit_squad_count_le", "max_squads": u32 }`。允许字段：<br>- 单位通道：`max_life_rate`、`armor_add`（固定护甲减伤，正整数或等级数组；仅在到达战场后生效、正伤害下限钳制为 `1`）、`move_speed_add`（米/秒）、`exp_rate`、`fire_range_add`（单位直燃地面火焰半径加值，米）、`fire_life_time_add`（单位直燃地面火焰持续时间加值，秒）；<br>- 技能通道：`damage_rate`、`attack_range_add`（米）、`attack_range_rate`、`attack_interval_add`（秒）、`attack_interval_rate`、`splash_range_add`（米）、`min_attack_range_add`（米）、`projectile_speed_add`（米/秒）、`projectile_count_add`（整发数）、`projectile_release_interval_add`（秒）、`projectile_scatter_radius_add`（米）、`projectile_life_rate`；<br>- 全局战术通道（专精）：`flank_travel_time_rate`、`mine_damage_rate`（友方哨戒导弹伤害倍率加成，多份叠加按 `trunc(base * (1 + rate))` 结算）、`shield_energy_rate`（仅对友方战场部署护盾装置按 `trunc(energy * (1 + rate))` 缩放，不影响随身屏障或个人能量护盾）。 |
| `targeting_rule` | 通用索敌与目标域规则修正；可选 `skill_scope: "main" \| "all_skills" \| "extra"`。支持字段：`toggle_air_attack`（翻转对空能力）、`keep_air_attack`（与 `toggle_air_attack: true` 联用时确保维持对空能力）、`inverse_lock_target`（翻转弹道锁定追踪）、`air_range_add` / `ground_range_add`（分域射程加值，米）、`air_score_offset` / `ground_score_offset`（分域距离评分偏移，米；负值降低评分以优先瞄准该域）、`air_damage_rate` / `ground_damage_rate`（分域伤害倍率增强）、`priority: "highest_life"`（射程内优先筛选当前生命最高目标，实时执行而不采用步首预计算索敌）。 |
| `sweep_override` | 通用扫射几何与方向覆写（仅作用于 `delivery.type == "sweep"` 主槽技能）：可选 `perpendicular`（覆写是否垂直扫射）、`reverse`（反转扫射方向）、`disable_direction_change`（禁用奇偶次攻击往返换向）、`length_add`（扫射长度加值，米）与 `width_add`（扫射宽度加值，米）。 |
| `deployment_trait` | 静态部署与战场能力特性：`trait: "free_redeploy"`（部署阶段免费重部署）或 `"rvo_team_group"`（开战建代理前已激活的非行进单位加入同型 RVO 避障分组，默认使用 `rvo.inner_radius`；延迟到达单位不加入同型分组）。 |
| `behavior` | L3 声明式战斗行为状态机（支持单位科技、装备与专精）：支持编译期类型化模板引用（`template` + `params`，展开自 `rules/behaviors/<template>.json`）与内联状态机（`initial`、`emp_policy`、`states`、`transitions`），完整契约见 [`fsm.md`](fsm.md)。 |
| `damage_rule` | 声明式伤害管线反应规则：`trigger`（`"on_pre_damage"` \| `"on_damage_dealt"` \| `"on_hit"`）、`skill_scope`（默认 `"main"`）、可选 `guard`（`target_kind: "any" \| "unit"`、`primary_only`、`exclusivity_group` 与同组高优先级胜出的 `priority`）及正交 `action`：<br>- `heal_attacker { ratio }`（`on_damage_dealt`）：按实际造成伤害与破盾能量之和的 `ratio` 回复攻击者生命。控制光束转化单位时以本次转化值计算，向下取整且不超过缺失生命，禁止回复时跳过；<br>- `execute { threshold, ignores_shield? }`（`on_pre_damage`）：目标当前生命 `<= threshold(level)` 时直接斩杀并跳过常规伤害结算；<br>- `percent_remaining_life { rate }`（`on_hit`）：对仍存活受击目标施加 `trunc(remaining_life * rate)` 无源伤害（无视承伤倍率与固定护甲、不写伤害事件与统计）；<br>- `secondary_splash { damage, splash_radius, hits_main_target?, affected_by_buff?, apply_buff? }`（`on_hit`）：主命中及回调完成后在命中中心发射二次范围溅射，并可对受击单位施加 `apply_buff`；<br>- `chain_bounce { select_range, preferred_range, delay, max_hops, damage_rate_per_hop }`（`on_hit`）：在延迟 `delay` 秒后从命中点向附近未忽略敌方单位/防御墙弹射；<br>- `spawn_ground_fire`（`on_hit`）：在命中中心按攻击者单位级地面火焰半径与持续时间生成 `fire` 地形（同坐标已有火场时刷新其寿命；攻击者死亡后已射出的在途投射物命中仍正常结算）。 |
| `squad_link` | 邻近编组协同链接：`link_distance`（米，边缘距离）、可选 `max_group_size`（生效上限人数，省略为不限）与 `mode`：<br>- `share_damage`：同阵营同源链接成员分摊单次承伤；<br>- `scale_damage { damage_rate_per_link }`：按链接伙伴数（不超过 `max_group_size - 1`）向技能伤害通道叠加正向伤害倍率。 |
| `intercept_missile` | 单位主动反导拦截能力（复用 `InterceptSpec` 全部字段：`attack`、`range_min`、`range_max`、`prepare_time`、`interval`、`cooling_time`、`rise_interval`、`decline`、`lower_limit`、`rise`、`probability`），附加 `weapon_count`（独立拦截槽位数，默认 `1`）与 `preemptive`（默认 `false`；为 `true` 时拦截锁定期间抢占并锁定主攻击槽位，回空闲后释放并重置主槽索敌）。 |
| `shield` | 声明式物理能量护盾原语（按最高 `priority` 胜出，装备优先级高于科技、不叠加）：<br>- `kind: "personal"`：`life_rate`（`> 0`，按 `trunc(max_life * life_rate)` 初始化个人护盾能量）与可选 `priority`（默认 `0`）；吸收任意 `>= 1` 的单次伤害且无溢伤穿透，科技源受 EMP 压制时保存剩余比例并在解除后恢复；<br>- `kind: "carried_dome"`：`radius`（米，`> 0`）、`energy`（正整数或 9 级数组）、可选 `recover_time`（秒，破盾后满额再生等待时长）与可选 `priority`（默认 `0`）；跟随宿主单位实时 `(x, z)` 坐标并在行进抵达时升起，宿主死亡或能量耗尽时失活且不发 `shield_destroyed`。 |
| `buff_trigger` | 声明式增益/减益触发器：`trigger`（`"on_hit"` \| `"on_be_hit"` \| `"on_battle_start"` \| `"periodic"`）、`target`（`"self"` \| `"other_allies"` \| `"allies_and_self"` \| `"enemies"`）、可选 `filter: UnitFilter`、`probability`（默认 `1.0`）、可选 `range`（米）与 `include_target_radius`（减去目标碰撞半径）、可选 `delay` / `interval`（秒）、`continuous`（持续追踪光环，开战启动窗口后每步刷新）、`queued`（受击方延迟至攻击者步末增益刷新队列结算）、内嵌 `buff: BuffSpec` 及可选 `spawn_terrain: { kind, radius, life_time, buff }`（命中中心生成圆形增益地形）。 |
| `buff_immunity` | 声明式状态与控制免疫原语（零数字 ID）：可选 `ignore_control_beam`（免疫控制光束转化、改为承受缩放直伤）、`ignore_buff_slow`（忽略增益写入的移速削弱）、`ignore_tower_loss_buffs`（忽略失塔减益）、`ignore_emp_buffs`（忽略 `disable_technology` 增益）、`ignore_debuffs`（忽略 `debuff: true` 增益）及 `ignore_buff_slugs: string[]`（额外忽略的语义增益 `slug` 列表）。 |
| `production` | 声明式衍生单位生产原语：`trigger` 取 `"periodic"`、`"on_death"` 或提供者机事件对象 `{"machine": "movement", "event": "<slug>"}`（如 `{"machine": "movement", "event": "emerge_start"}`）；周期与事件触发通过 `spec: { unit, level ("parent" \| u32), max_batch, max_alive, per_time, appear ("immediate" \| "immediate_fx" \| "transition" \| "underground_emerge" \| "produced" \| "emerge_from_owner"), interval?, produce_time?, frame? ("none" \| "parent" \| "parent_body"), offsets?: [{x, z}], unit_life_rate?, unit_damage_rate?, summon_time? }` 声明生产线参数，`"on_death"` 通过 `unit`、`count`（单值或按等级数组）与可选 `level` 声明死亡分裂产兵；固定 `level` 须为 `1` 或严格小于产物单位 `max_level` 的正整数。 |
| `rebirth` | 声明式阵亡复活原语（固定单个自身复活）：`count`（每单位可复活次数）、`cost_time`（总复活等待秒数）、`rebirthing_time`（末尾升起阶段秒数）与可选 `follow`（追踪同型存活友军的飞行/队列插槽参数；省略时原地等待复活并保持己方未败）。 |

---

## 命中结算与槽位修正契约

### 单次命中确定性管线

单个 `SkillSpec` 的 `effects.on_hit` 至多声明 1 条 `damage`、1 条直接 `apply_buff`、1 条 `spawn_terrain`。单次命中（或扩散波单圈、扫射单段）按不可重排顺序结算：

1. **解析命中中心**：存在有效阻挡能量护盾且 `shield_blocks_center == true` → 盾交点；否则 `origin == "self"` → 施法者位置（扩散波使用冻结波心）；否则 → 目标/落点位置。
2. **单体被护盾吸收分支**（`splash_radius == 0` 且命中能量护盾）：护盾扣除 `shield_override` 或常规伤害 → 分发空目标命中回调与二次伤害 → 跳过直接 `apply_buff` → 执行 `spawn_terrain`（若声明）。
3. **普通与范围命中分支**：按确定性空间检索顺序筛选目标（排除 `Hide`）→ 先结算阻挡盾并过滤受盾保护目标 → 逐目标结算 `damage`（零伤害不短路，仍记入 `struck.targets`；`ignites_oil` 点燃范围内油污）→ 按注册顺序分发命中回调与二次伤害 → 按 `struck.targets` 写入直接 `apply_buff` → 在命中中心执行一次 `spawn_terrain` → 步尾统一死亡清理。

### 射程组合与槽位修正路由

设主槽有效射程为 `R`：

- 主槽（`"main"`）单槽 / `standalone` / `group` 核心槽使用 `range`；`group` 原生非核心子槽使用 `R + 10 m`；
- `join_group` 并入子槽使用 `R + range.main_plus`（省略默认 `+0 m`，替代 `+10 m` 不叠加），默认 `modifier_group = "main"`、`hit_callbacks = "main"`；
- 其他副槽声明 `range: {"main_plus": N}` 时使用 `R + N`，否则使用自身 `range`；默认 `modifier_group = "extra"`，EMP 免疫继承所属科技的 `emp_immune`（主槽固定 EMP 免疫）。
- **直接属性修正分组路由（`skill_scope` × `modifier_group`）**：省略 `skill_scope` 时，科技与专家默认覆盖 `main`，装备（含友军光环）默认覆盖 `main` 与 `extra`，设施行动默认覆盖全部三组（`main`/`extra`/`isolated`）；显式指定 `skill_scope: "main" | "extra" | "all_skills"` 按对应组精确投递。

### 十进制字段量化矩阵

所有 JSON 数字按 IEEE-754 `f64` 解析，严格拒绝 `NaN`、无穷大与越界值，禁止写入原始 Q32.32 大整数：

| 字段类别 | 覆盖字段 | 量化规则 |
| --- | --- | --- |
| 技能通用空间（米） | `range`、`min_range`、`extra_shield_range`、`range.main_plus`、`splash_radius`、`wave.step_radius`、`group.targeting.search_range`、`delivery.projectile.{speed, extra_search_range, pre_flight_height}`、`delivery.gate_production.line.offsets.*`、`BuffSpec.{attack_range_value, move_speed_value}` | 量化至 `1 mm` 整数格（`round(v * 1000)`）；`target_offset_radius` 非零时按 `1 cm` 格量化。 |
| 技能通用时间（秒） | `timing.*`、`delivery.projectile.release_interval`、`wave.interval`、`group.firing.fire_delay`、`delivery.gate_production.line.{interval, appear}`、技能内 `BuffSpec.{duration, step_time}`、`spawn_terrain.{life_time, fire_life_time}` | 量化至 `0.0005 s` 整数格 → Q32.32 秒 → 除以内核步长 `LOGIC_DELTA_RAW` 取整步。 |
| 扫射参数 | `sweep.{damage_interval, damage_delay, hit_caps[].radius}` | 向零截断 `trunc(v * 2^32)`。 |
| 角度（度） | `attack_half_angle`、`mounts.{rotation_speed, arcs.*}` | 量化至 `0.001°` 毫度整数格。 |
| 通用 `Effect[]`、行为模板与 `BuffSpec` 数值 | `stat_modifiers`、`targeting_rule`、`sweep_override`、`damage_rule`、`squad_link`、`intercept_missile`、`behavior` 模板/状态机全部十进制数值字段、`BuffSpec` 各 `*_rate` | 向零截断 `trunc(v * 2^32)`。 |
| 主槽比例与通用逐击倍率 | `damage.rate_of_main`、`self_destruct.explosion.amount.multiplier`、非激光 `damage_multipliers[]` | 最近取整 `round(v * 2^32)`（半值远离零）；非激光预热/缩放段对修正后伤害做 Q32 乘法向下取整且至少为 `1`，`1.0` 段保留原值。 |
| 激光递增倍率 | `laser` 武器的 `damage_multipliers[]`（含搭配 `rate_of_main` 时的原始浮点 `rate`） | 保留 IEEE-754 `f64`，按 `(base_lv as f64 * rate * multiplier).trunc() as i64` 截断后再进入属性修正管线；快照读取第 `0` 阶。 |

---

## 调度、抢占与录制投影

- **初始时钟与随机流顺序**：开战注册槽位按 `order < main.order` 副槽升序 → 主槽及分组成员 → `order > main.order` 副槽升序完成初始间隔抽样（`interval_offset == 0` 不消费随机流）；详细步序见 [`architecture.md`](../simulation/architecture.md#单帧推进序与随机流契约)。
- **主槽静止窗口（`main_at_rest`）与唯一抢占锁**：同一单位维护唯一主槽抢占锁（`transient` / `permanent`），`transient_preemptive`、`fsm_controlled` 与反导拦截统一通过该锁仲裁；永久接管生效后拒绝新的临时抢占。
- **MCFR `runtime_slot` 分配顺序**：主槽核心与原生分组子槽 → 按 `order` 升序排列的全部已解锁副槽与 `join_group` 子槽；时间轴通过 `(unit_slug, slot_id, subslot_index)` 暴露稳定语义键。

---

## 规范形式

- 普通主炮使用 `main_weapon`（默认挂点 `[0]` 时省略 `mounts`），科技同名副武器优先内联于 `technologies.<id>.weapon`，常驻/异名/多槽显式声明于 `skill_slots`；禁止重复定义同一槽位；
- `join_group` 槽位仅声明挂点、组策略、可选 `range.main_plus` / `attack_half_angle` 覆写与 `policy`，禁止重复声明技能字段；
- `damage` 与 `on_hit` 互斥，单纯伤害优先写 `damage` 简写；`effects` 数组保持声明顺序，`stat_modifiers` 禁止出现冗余全零条目；
- 所有可选标志等于默认值（`false`，或 `lock_target` / `quick_switch_target` / `shield_blocks_center` 为 `true`）、可选数值为 `0` 时省略，所有跨实体引用使用规范 `slug`。

---

## 排除字段

- **独立 `skills.json` 分片与旧式嵌套外壳**：禁止顶层 `skills.json`、旧式 `attack` / `extra_weapons` / `main_skill` 字段，以及已移除的 `topology` / `cadence` / `impact` / `effects` / `overrides` / `initial_state` / `side_arm` / `policy.range_source` 写法；
- **内部类名与数字编码**：禁止 `effect.kind` 旧类名、数字 `mech_type`、数字 `buff.id` 与数字 `source_id`；
- **视觉与多语言内容**：音效、VFX 预设、骨骼坐标与文案归 [`assets/manifest.json`](pack.md#视觉与本地化资产清单assets)。

---

## 待决问题

无。
