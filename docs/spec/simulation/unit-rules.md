# 单位数值配置规范（Unit Rules）

## 范围

本契约定义[构建静态目录](../../../catalogs/README.md) `units` 映射中所有可部署与衍生编队单位（Formation Units）的基线战斗数据。映射键为文档中使用的规范单位名，条目内的 `id` 为原生单位类型编号。模拟器从这些条目推导每个单位的基础战斗配置；[布局规范](../document/layout.md)决定参战单位，[数据层](architecture.md#数据层)在其上叠加各类修正。

## 文件形态

静态目录的 `units` 分片为 JSON 对象。每个单位条目遵循 [`UnitSpec`](../../../crates/document/src/build_catalog.rs) 结构，涵盖战斗字段、部署与研发元数据、经济参数、经验、反应堆核心分值以及可选本地化文案；未知字段一律拒绝。下例展示战斗核心字段的嵌套形态：

```json
{
  "units": {
    "marksman": {
      "id": 2,
      "main_skill": 2001,
      "formation": {
        "members": 1,
        "slot_size": 20,
        "footprint": {"width": 20, "depth": 20}
      },
      "attack": {
        "weapons": {"mode": "normal", "indices": [0], "per_skill": 1},
        "path": {"type": "projectile", "count": 1}
      }
    }
  }
}
```

## 通用战斗字段

下表中自 `base_damage` 起的字段均归属 `attack` 子对象。

| 字段 | 含义 |
| --- | --- |
| 映射键、`id` | 分别对应布局中的规范单位名与 MCFR 中的 `unit_type_id`。 |
| `main_skill` | 原生 `MechData.mainSkillID`，用于确定主技能在单位技能列表中的排序位置。 |
| `extra_weapons` | 单位可研发的各类额外武器科技在主技能之外附加的技能（限本 Schema 可表达的形态）：包含科技标识、技能编号、`use_main_skill_range`、`damage_by_level`、`ignore_equipment`（对应 `ignoreEquipmentEffect`，标明不受装备修正）、`shield_damage`（对应非负 `energyShieldDamage`，命中护盾时代替普通伤害）、与主技能同构的 `attack`；若命中生成地面火，含 `fire.life_time`（`fireLifeTime`，单位秒）；若为常驻先发自爆技能，含 `preemptive` 触发条件（`life_below`）、`buff`（`buffDatas`：`id`、秒级 `duration`、`divide`、`additive`、`debuff`、`invincible`、米/秒 `move_speed_value`、`FPoint` 原始倍率 `move_speed_rate` 与 `amplify_damage_rate`、整米 `attack_range_value`、写入时一次性扣除的当前血量 `FPoint` 原始比例 `current_life_rate`、`disable_technology` 是否禁用科技；普通额外武器的 `buff` 对应其 `buffID` 且字段同构）与 `explosion`（`damage`、`damage_multiplier`、`friendly_fire` 以及单位阵亡遗留的 `dead_fire` 秒级 `life_time` 与米级 `radius`）；若为支援技能，含其门控的生产线 `production`（产出单位 `unit_type_id`、等级 `level` 如 `parent` 继承宿主等级、最大批次数 `max_batch` 与最大同时存活数 `max_alive` 省略表示无上限、每批数量 `per_time`、秒级间隔 `interval`、秒级现身时长 `appear`，以及相对宿主根节点或机甲主体 `frame` 的右向/前向米制偏移 `offsets`）。行为规则见 [`docs/rules/extra_weapons.md`](../../rules/extra_weapons.md)；省略表示无额外武器。 |
| `explosion` | 主技能为自爆的单位阵亡时造成的爆炸伤害：`damage` 取自技能 `attack` 伤害或引爆前当前血量（`current_life`），乘以 `damage_multiplier`；`friendly_fire` 决定是否波及友军。省略表示无。 |
| `formation.members` | 单个编队创建的原生机甲成员数量。 |
| `formation.slot_size` | 原生成员网格槽位尺寸，用于推导编队行列数。 |
| `formation.footprint` | 原生单位卡牌基础宽深，用于生成各成员相对坐标。 |
| `domain` | 单位所处空间域：`ground`（地面）或 `air`（空中）。 |
| `size` | 用于目标筛选与匹配的单位体型分级。 |
| `rvo` | [RVO 避障规则](../../rules/rvo.md)所需的内外半径、体型、碰撞优先级与避让权重。 |
| `free_move` | 移动时是否可无视朝向直接以全速行进。省略表示 `false`。 |
| `max_life` | 未经修正的 1 级单机甲最大血量。 |
| `collision_radius` | 移动、射程判定与受击检测使用的原生机甲半径。 |
| `move_speed`、`rotate_speed` | 机甲移动速度与主体转向速度。 |
| `has_body` | 原生 `MechData` 是否具有独立的机甲主体（炮塔/车身分离）。 |
| `mech_search` | 对应 `MechData.isEnableMechSearchTarget`：单位自身运行独立索敌，移动跟随该索敌且不由技能改写。规则见 [`docs/rules/standalone_weapons.md`](../../rules/standalone_weapons.md)；省略表示 `false`。 |
| `independent_aim` | 主武器是否接收独立于机甲主体朝向的瞄准方向。仅具备机甲主体的单位携带此字段；省略表示不适用。 |
| `underground` | 仅当 `MechData.moveType` 为 `Underground` 时存在：潜地时长（`enter`）、破土时长（`exit`）、破土阶段保持隐匿的时长（`exit_keep`）及潜地态射程（`attack_range`）。规则见 [`docs/rules/underground.md`](../../rules/underground.md)。 |
| `base_damage` | 扣除攻击路径专属攻击次数倍率之前、未经修正的 1 级机甲基础伤害。 |
| `min_range`、`range`、`attack_half_angle` | 原生交战距离上下限与主技能有效攻击半角。 |
| `targets`、`lock_target` | 原生对地/对空目标接纳标志，以及弹道/技能目标锁定标志。 |
| `quick_switch_target` | 周期性索敌是否允许在不离开当前攻击状态的前提下替换仍存活的攻击目标。已阵亡或失效目标的替换遵循独立的原生分支。 |
| `timing.*` | 原生攻击间隔、随机抖动偏移、初始冷却、准备、攻击判定点、后摇与冷却阶段时长。 |
| `splash_radius` | 原生基础范围伤害半径；`0` 表示无范围效果。 |
| `fire_damage` | 技能 `ProjectileSkillData.damageType` 为 `Fire`：命中范围触及油污时将其点燃。规则见 [`docs/rules/terrain.md`](../../rules/terrain.md)；省略表示 `false`。 |
| `self_splash`、`diffusion` | `useSelfSplash` 表示范围伤害以释放单位自身为中心测算；`diffusion` 对应 `isDiffusion` 的秒级间隔 `interval` 与米级步进 `speed`，表示伤害范围从落点出发每经 `interval` 向外扩展 `speed`。规则见 [`docs/rules/extra_weapons.md`](../../rules/extra_weapons.md)；省略表示均不启用。 |
| `side_arm` | 副武器额外技能参数：`sideArmSearchRange` 表示在主技能锁定目标周围多少米内自主索敌，`sideArmFireDelay` 表示在主技能发起一击后延迟多少秒启动自身攻击。规则见 [`docs/rules/extra_weapons.md`](../../rules/extra_weapons.md#副武器side-arm)；仅当 `weapons.mode` 为 `side_arm` 时存在。 |
| `melee` | 主技能的 `SkillData.isMeleeAttack` 标志，驱动战斗内的近战分支并决定目标筛选中的近战/远程分类。 |
| `default_rotation_search` | 主技能的 `useDefaultRotationSearchTarget` 标志：索敌评分以各武器静息默认朝向为基准，而非当前实际朝向。规则见 [`docs/rules/standalone_weapons.md`](../../rules/standalone_weapons.md)；省略表示 `false`。 |

编队行列数由 `members`、`slot_size` 与 `footprint` 推导：列数为 `footprint.width / slot_size`，行数为容纳全部成员所需的行数。旋转编队不会按转置后的宽深重新切分行列，`MechPositionManager.CalculateMechLocalPosition` 是在宽深互换的占地矩形上交换行列计数排布，即旋转后的行数为未旋转时的列数（例如旋转后的 Fang 排成 3 列 × 6 行，而非 2 列 × 9 行）。两种排布应用相同的单成员抖动偏移。网格及其抖动先按 `+z` 朝向生成，再随编队朝向整体旋转：蓝方主战区不旋转，红方旋转半圈，侧翼部署则旋转四分之一圈并面向战场中央（左侧翼朝向 `+x`，右侧翼朝向 `-x`，不论部署方阵营）。抖动常量、成员随机数流、更新顺序与身份编号分配属于内核机制；真机录制器在 `S(0)` 按阵营、世界 `z`、世界 `x` 顺序分配部署单位 ID，编队成员列表保持原生槽位顺序，首帧更新期间衍生的单位排在全部部署单位之后且无原生编队归属。详见 [MCFR 身份编号与平局规则](../mcfr/mcfr.md#身份编号与平局规则)。

`independent_aim` 仅对具有独立机甲主体的单位有意义；无主体单位不存在可供对照的主体朝向，因此该字段必须省略。

## 武器拓扑与攻击路径

武器调度拓扑与攻击效果路径相互正交：

- `weapons.mode` 取值为 `normal`、`group`、`standalone` 或 `side_arm`。`standalone` 单位的武器各自构成并列独立技能，每个技能携带 `per_skill` 门武器（见 [`docs/rules/standalone_weapons.md`](../../rules/standalone_weapons.md)）；`side_arm` 仅用于额外武器技能，将其全部武器装入单个技能（与 `normal` 类似），并与主技能错拍开火。
- `indices` 按原生技能声明顺序列出每门武器的原生索引，列表长度即武器总数。开火调度按列表位置执行，而录制中的武器瞄准与弹道释放记录按原生索引标识（例如 Hound 的唯一武器索引为 `2`）。`per_skill` 决定每多少门武器组成一个 `FightSkill`。
- `fusillade` 与 `allow_same_target` 仅在 `group` 模式下必填，不得用默认值替代缺失的原生数据。
- `rotation_speed` 仅在原生技能定义了不同于机甲主体 `rotate_speed` 的独立武器转速时存在（例如 Wraith 武器转速为 `90` 而主体转速为 `120`）；受限射界武器按该转速转向。
- `mount` 为非 `Default` 时的原生 `weaponMountNode`（`mech` 或 `mech_body`）。带射界限制的武器在 `mech_body` 下围绕炮塔主体转动，否则围绕单位根节点转动。
- `arcs` 按 `indices` 顺序逐武器给出，仅当至少一门武器存在相对主体的射界限制时出现：记录相对主体的 `default` 默认角，以及受限武器向 `left` 和 `right` 各自可转动的范围；原生配置为负数的一侧省略，两侧均缺失时表示武器可自由旋转。静息朝向正前方且射界不宽于静息方向的武器与单位同向，不写出射界对象。
- `fixed_to_body` 仅对原生 ID 为 `27` 的 Raiden 为 `true`：`FightWeapon` 构造函数为它的每门武器分配绑定至主体的独立变换；原生数据表无此列，由提取脚本依据 ID 写入，默认 `false`。

`path` 标记联合包含 8 种变体：

- `projectile`：弹道数量、释放间隔、飞行与目标偏移参数、拦截标志及弹道生存时长；
- `direct`：直接命中效果；
- `suicide`：攻击结算夺走自身血量（`SuicideEffect`），用于自爆技能；
- `around`：以自身为中心的先发范围打击，含敌方检索半径与触发所需目标数阈值；
- `support`：攻击本身不造成伤害的先发技能，用于门控生产线；
- `laser`：按攻击次数递增的伤害倍率序列；
- `control_beam`：预热攻击次数与预热伤害倍率；
- `sweep`：`FightSweepSkill` 沿目标方向扫射的条带参数，包括是否垂直于目标连线、条带长度与宽度、分段数与段间距、延迟以及按目标半径区分的重复受击间隔。行为规则见 [`docs/rules/sweep.md`](../../rules/sweep.md)。

单发与多发弹道由 `path.count` 区分；近战与远程由所有路径共享的 `melee` 区分；编组/齐射调度仍留在武器拓扑中。诸如 `grouped_projectile` 等组合命名类型不属于本配置 Schema。

## 量纲与数值边界

配置值统一采用米、秒、度表示，不附带单位后缀。空间量须量化到 `1 mm`，时间量须量化到 `0.0005 s`，角度量须量化到 `0.001°`。激光/控制光束的无量纲倍率须为正有限实数。底层原生 Q32.32 定点表示与运算次序归模拟器内核私有。

各攻击时序阶段保持独立存储，因为原生状态机分别对每个阶段执行量化与消耗。

## 模拟器读取的配置

二进制在编译期从 [`catalogs/`](../../../catalogs/README.md) 装配并内嵌单一活跃 `GAME_VERSION` 的静态目录。`SimulationCatalog` 从与文档校验同一份目录编译出单位、能量塔与地图配置。严格路径上拒绝声明了其他构建版本的文档（历史文档须先经 [`mechcore migrate`](../mechcore/migrate.md) 迁移）。加载目录本身不保证模拟器已覆盖所有机制：需要未支持编队生成器或攻击路径的战斗会按名拒绝。

## 规范形式

每份目录为每个单位保留唯一条目，以规范蛇形命名（`snake_case`）为键并按字典升序排列；单位名称与原生数字 ID 在同一构建内均唯一。

数组顺序承载语义：武器 `indices` 与对应 `arcs` 严格保持原生武器顺序；额外武器、生产线偏移与攻击路径参数保持来源顺序；按等级索引的数组从最低等级升序排列；编队成员顺序与 MCFR 身份顺序遵循[身份编号与平局规则](../mcfr/mcfr.md#身份编号与平局规则)。

## 排除字段

本配置仅描述单个单位的静态基线，不承载驱动战斗的运行时机制：

- **模拟时钟、数值精度与随机数实现**：归内核所有，原生 Q32.32 表示与运算顺序亦同。
- **布局、科技、状态与装备**：均在运行时对单位施加修正；预先折叠会破坏基线语义。
- **抖动常量、成员随机数流、更新顺序与身份分配**：属于内核公共机制，不在单单位配置中重复声明。
- **仅限研究的诊断字段**。
- **单单位级版本字段**：`schema_version` 与 `build` 统一声明在目录根节点。
- **组合形态的攻击路径类型**：不引入 `grouped_projectile` 等组合类型；单/多发由 `path.count` 表达，近战/远程由 `melee` 表达，编组或齐射由武器拓扑表达。

## 待决问题

**省略字段是否允许表示不同于默认值的第三语义？** 目前 `independent_aim` 是唯一例外：省略代表单位没有可供对照的独立机甲主体，这与显式 `false` 语义不同；其余所有省略字段均等价于其默认值。需要决定本 Schema 是正式接纳这一模式并显式记录规则，还是为 `independent_aim` 引入明确的三态取值。
