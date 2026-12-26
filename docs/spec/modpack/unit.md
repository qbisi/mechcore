# 单位数值配置规范（Unit Rules）

## 范围

本契约定义 [`ModPack`](pack.md) 数据分片（`packs/<id>/data/units.json`）中 `units` 映射所承载的所有可部署与衍生编队单位（Formation Units）基线战斗数据。映射键为文档中使用的规范单位名，条目内的 `id` 为规则包单位类型编号。模拟器从这些条目推导每个单位的基础战斗配置；[布局规范](../document/layout.md)决定参战单位，[数据层](../simulation/architecture.md#数据层)在其上叠加各类修正。

## 文件形态

静态目录的 `units` 分片为 JSON 对象。每个单位条目遵循 [`UnitSpec`](../../../crates/document/src/build_catalog.rs) 结构，涵盖战斗字段、部署与研发元数据、经济参数、经验、反应堆核心分值以及可选本地化文案；未知字段一律拒绝。下例展示战斗核心字段的嵌套形态：

```json
{
  "units": {
    "sniper": {
      "id": 2,
      "formation": {
        "members": 1,
        "slot_size": 20,
        "footprint": {"width": 20, "depth": 20}
      },
      "skill_slots": {
        "main": {
          "order": 0,
          "role": "main",
          "skill": "sniper_main",
          "scheduling": {"kind": "primary"},
          "topology": {"layout": "single", "indices": [0], "per_skill": 1}
        }
      }
    }
  }
}
```

## 通用战斗字段

武器技能逻辑定义在独立分片 [`data/skills.json`](skills.md) 中，单位条目通过 `skill_slots` 挂载技能槽并可选声明 `ammo_pools`；旧内联字段（`main_skill`、`attack`、`extra_weapons`、顶层 `explosion`）已被移除，出现任一旧字段将在加载期直接拒绝。

| 字段 | 含义 |
| --- | --- |
| 映射键、`id` | 分别对应布局中的规范单位名与 MCFR 中的 `unit_type_id`。 |
| `skill_slots` | 单位声明的技能槽映射（键为宿主内唯一 `slot_id`），包含恰好 1 个 `role: "main"` 主槽与 0..N 个 `role: "extra"` 副槽；每个槽位绑定 `data/skills.json` 中的 `skill` slug、更新顺序 `order`、解锁条件 `unlock`、初始状态 `initial_state`、传送延迟 `deferred_on_travel`、跨槽调度 `scheduling`、炮口硬件拓扑 `topology`、可选 `join_group` 覆写 `overrides` 与策略 `policy`。完整契约见 [`skills.md`](skills.md)。 |
| `ammo_pools` | 可选共享弹药池映射（键为 `pool_id`），声明基础弹量 `base` 与按已解锁 `slot_id` 累加的 `bonus_by_slot`，供技能槽通过 `policy.ammo_pool` 共享扣减并由 [`behaviors_v1`](fsm.md) 监控耗尽切换。省略表示无共享弹药池。 |
| `formation.members` | 单个编队创建的机甲成员数量。 |
| `formation.slot_size` | 成员网格槽位尺寸，用于推导编队行列数。 |
| `formation.footprint` | 单位卡牌基础宽深，用于生成各成员相对坐标。 |
| `domain` | 单位所处空间域：`ground`（地面）或 `air`（空中）。 |
| `size` | 用于目标筛选与匹配的单位体型分级。 |
| `rvo` | 局部采样避障（RVO）所需的内外半径、体型、碰撞优先级与避让权重。 |
| `free_move` | 移动时是否可无视朝向直接以全速行进。省略表示 `false`。 |
| `max_life` | 未经修正的 1 级单机甲最大血量。 |
| `collision_radius` | 移动、射程判定与受击检测使用的机甲碰撞半径。 |
| `move_speed`、`rotate_speed` | 机甲移动速度与主体转向速度。 |
| `has_body` | 单位是否具有独立的机甲主体（炮塔/车身分离）。 |
| `mech_search` | 单位自身是否运行独立索敌（移动跟随该索敌且不由技能改写）；省略表示 `false`。 |
| `independent_aim` | 主武器是否接收独立于机甲主体朝向的瞄准方向。仅具备机甲主体的单位携带此字段；省略表示不适用。 |
| `underground` | 仅当单位支持潜地移动时存在：潜地时长（`enter`）、破土时长（`exit`）、破土阶段保持隐匿的时长（`exit_keep`）及潜地态射程（`attack_range`）；潜地期间按配置隐匿并切换潜地射程，破土后在 `exit_keep` 窗口内维持隐匿。 |

编队行列数由 `members`、`slot_size` 与 `footprint` 推导：列数为 `footprint.width / slot_size`，行数为容纳全部成员所需的行数。旋转编队不会按转置后的宽深重新切分行列，`MechPositionManager.CalculateMechLocalPosition` 是在宽深互换的占地矩形上交换行列计数排布，即旋转后的行数为未旋转时的列数（例如旋转后的 Fang 排成 3 列 × 6 行，而非 2 列 × 9 行）。两种排布应用相同的单成员抖动偏移。网格及其抖动先按 `+z` 朝向生成，再随编队朝向整体旋转：蓝方主战区不旋转，红方旋转半圈，侧翼部署则旋转四分之一圈并面向战场中央（左侧翼朝向 `+x`，右侧翼朝向 `-x`，不论部署方阵营）。抖动常量、成员随机数流、更新顺序与身份编号分配属于内核机制；真机录制器在 `S(0)` 按阵营、世界 `z`、世界 `x` 顺序分配部署单位 ID，编队成员列表保持原生槽位顺序，首帧更新期间衍生的单位排在全部部署单位之后且无原生编队归属。详见 [MCFR 身份编号与平局规则](../mcfr/mcfr.md#身份编号与平局规则)。

`independent_aim` 仅对具有独立机甲主体的单位有意义；无主体单位不存在可供对照的主体朝向，因此该字段必须省略。

## 武器拓扑与技能挂载

单位的炮口硬件拓扑（`layout`、`indices`、`per_skill`、`fusillade`、`allow_same_target`、`rotation_speed`、`mount`、`arcs`、`fixed_to_body`、`default_rotation_search`）、跨槽调度策略（`primary`、`independent`、`join_group`、`side_arm`、`transient_preemptive`、`fsm_controlled`）与技能投射管线（`targeting`、`cadence`、`delivery`、`impact`、`effects`）统一由 [`skills.md`](skills.md) 规范，不再内联于单位条目中。

## 量纲与数值边界

配置值统一采用米、秒、度表示，不附带单位后缀。空间量须量化到 `1 mm`，时间量须量化到 `0.0005 s`，角度量须量化到 `0.001°`。激光/控制光束的无量纲倍率须为正有限实数。底层 Q32.32 定点表示与运算次序归模拟器内核私有。

## 模拟器读取的配置

引擎在运行时从外部加载的 [`ModPack`](pack.md)（`packs/<id>/data/`，支持叠加叠层包）装配静态目录，核心二进制不内嵌具体规则包数据。`SimulationCatalog` 从与文档校验同一份目录编译出单位、技能、能量塔与地图配置。严格路径上拒绝与当前加载包 `compat_build`（缺省为 `pack_version`）不匹配的文档（历史文档须先经 [`mechcore migrate`](../mechcore/migrate.md) 迁移）。加载目录本身不保证模拟器已覆盖所有机制：需要未支持编队生成器或技能拓扑组合的战斗会按名拒绝。

## 规范形式

每份目录为每个单位保留唯一条目，以规范蛇形命名（`snake_case`）为键并按字典升序排列；单位名称与数字 ID 在同一构建内均唯一。

数组顺序承载语义：武器 `indices` 与对应 `arcs` 严格保持炮口声明顺序；各槽位按 `order` 升序参与初始化与更新；按等级索引的数组从最低等级升序排列；编队成员顺序与 MCFR 身份顺序遵循[身份编号与平局规则](../mcfr/mcfr.md#身份编号与平局规则)。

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
