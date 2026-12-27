# 实体配置规范（Units / Structures / Contraptions）

## 范围

本契约定义 [`ModPack` v2](pack.md) 中 `rules/entities/` 下三类可参战实体目录的静态规则 Schema：

- `rules/entities/units/<unit>.json`：所有可部署与衍生单位（Units）的底盘、编队、避障、经济、经验、核心分值、内联技能槽（`skill_slots`）、单位科技（`technologies`）与私有状态机（`behaviors`）；
- `rules/entities/structures/<structure>.json`：基地能量塔（`kind: "tower"`）与可部署防御建筑（`kind: "fortification"`）；
- `rules/entities/contraptions/<contraption>.json`：战场装置（护盾发生器 `shield`、哨戒导弹 `missile`、反导拦截器 `interceptor`）。

本契约刻意不定义：

- 技能投射管线、槽位装配细节与统一效果原语 `Effect[]`（见 [`skills.md`](skills.md)）；
- `behaviors_v2` 状态机的事件、守卫与动作语义（见 [`fsm.md`](fsm.md)）；
- 仿真单帧推进序、三通道属性合成公式与确定性算法（见 [`architecture.md`](../simulation/architecture.md#数据层)）；
- 展示名称、多语言文案与视觉模型配置（见 [`pack.md`](pack.md#视觉与本地化资产清单assets)）。

---

## 完整字段形态

### 单位单文件 `rules/entities/units/<unit>.json`

每个单位独立为一个 JSON 文件，文件名 `<unit>` 即其整包唯一规范 `slug`（满足 `^[a-z][a-z0-9_]{0,63}$`）；顶层采用严格校验（`deny_unknown_fields`）。

```json
{
  "deployable": true,
  "footprint": { "width": 20, "depth": 20 },
  "formation": {
    "members": 1,
    "slot_size": 20,
    "footprint": { "width": 20, "depth": 20 }
  },
  "domain": "ground",
  "size": "medium",
  "max_life": 1500,
  "collision_radius": 8,
  "move_speed": 8,
  "rotate_speed": 70,
  "has_body": true,
  "rvo": { "outer_radius": 8, "inner_radius": 4, "size": "l", "collider_priority": 6, "priority": 0.006 },
  "price": { "supply": 100, "upgrade_supply": 50 },
  "experience": {
    "upgrade_exp": [650, 1400, 2200, 3000, 3800, 4600, 5400, 6200],
    "loot_exp": [100, 200, 300, 400, 500, 600, 700, 800, 900]
  },
  "core_score": [100, 100, 100, 100, 100, 100, 100, 100, 100],
  "skill_slots": {
    "main": {
      "order": 0,
      "role": "main",
      "scheduling": { "kind": "primary" },
      "topology": { "layout": "single", "indices": [0], "per_skill": 1 },
      "skill": { "...": "内联 SkillSpec，见 skills.md" }
    }
  },
  "technologies": {
    "long_barrel": {
      "supply": 200,
      "effects": [{ "type": "stat_modifiers", "attack_range_add": 40 }]
    }
  }
}
```

#### 单位底盘、经济与挂载字段

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `deployable` | `bool` | 必填 | 是否为商店/布局可直接部署的基础单位；`false` 表示仅能由产兵或召唤衍生的单位。 |
| `footprint` | `{ width, depth }` | 可部署单位必填 | 单位部署格占地宽深（米）；衍生单位可省略。 |
| `research_limit` | `u32` | 可选 | 本单位同时可研究的科技上限；省略时回退至 `rules/world.json` 的 `default_research_limit`。 |
| `formation` | `{ members, slot_size, footprint }` | 必填 | 编队成员数 `members`、单成员网格槽位尺寸 `slot_size`（米）与编队生成占地 `footprint`。 |
| `domain` | `"ground"` \| `"air"` | 必填 | 单位基础空间域。 |
| `size` | `"small"` \| `"medium"` \| `"huge"` | 必填 | 单位体型分级，供 `UnitFilter` 匹配与巨型单位绕塔路径判定使用。 |
| `max_life` | `i64` | 必填 | 未经修正的 1 级单成员最大生命值。 |
| `collision_radius` | 小数（米） | 必填 | 移动、射程判定与受击检测使用的碰撞半径。 |
| `move_speed` | 小数（米/秒） | 必填 | 基础移动速度。 |
| `rotate_speed` | 小数（度/秒） | 必填 | 单位底盘转向速度。 |
| `has_body` | `bool` | 必填 | 是否具备独立炮塔/车身分离结构。 |
| `free_move` | `bool` | 可选（默认 `false`） | 移动时是否可无视当前朝向直接以全速行进。 |
| `mech_search` | `bool` | 可选（默认 `false`） | 单位自身是否运行独立索敌（移动跟随该索敌且不由技能槽改写）。 |
| `underground` | `{ enter, exit, exit_keep, attack_range }` | 可选 | 仅当单位具备固有潜地移动能力时声明：潜入时长（秒）、破土时长（秒）、破土后维持隐匿时长（秒）及潜地态射程（米）。 |
| `rvo` | `{ outer_radius, inner_radius, size, collider_priority, priority }` | 必填 | 局部避障（RVO）内外半径（米）、体型档（`xs`/`s`/`m`/`l`/`xl`/`xxl`）、碰撞优先级与避让权重。 |
| `price` | `{ supply, upgrade_supply, unlock_supply?, wears_equipment? }` | 可部署单位必填 | 购买/升级/解锁费用（补给）及是否可穿戴装备（`wears_equipment` 默认 `true`）。 |
| `experience` | `{ upgrade_exp: i64[], loot_exp: i64[] }` | 必填 | 按等级升序排列的升级经验表与击杀掉落经验表。 |
| `core_score` | `i32[]` | 必填 | 战后单名存活成员按等级升序排列的核心伤害分值表。 |
| `skill_slots` | `Map<slot_id, SkillSlotSpec>` | 必填 | 宿主内唯一键映射的技能槽，含恰好 1 个 `role: "main"` 主槽与 `0..N` 个 `role: "extra"` 副槽；每个非 `join_group` 槽位直接内联 `skill` 对象，`join_group` 槽位省略 `skill` 并继承 `target_slot` 技能。详见 [`skills.md`](skills.md)。 |
| `technologies` | `Map<tech_slug, TechSpec>` | 可选 | 本单位可研发的科技表，每条声明 `supply: i32`、可选 `emp_immune: bool`（默认 `false`）与 `effects: Effect[]`（见 [`skills.md`](skills.md#统一效果原语effects)）。 |
| `behaviors` | `BehaviorMachine[]` | 可选 | 仅作用于本单位的私有 `behaviors_v2` 状态机列表（如绑定本单位特定槽位的阈值或血量抢占状态机）；声明非空 `behaviors` 时包清单须包含 `"behaviors_v2"` 能力。详见 [`fsm.md`](fsm.md)。 |

#### 编队成员网格排布规则

编队行列数由 `formation.{members, slot_size, footprint}` 推导：列数为 `footprint.width / slot_size`，行数为容纳全部成员所需的行数。旋转编队时不在转置宽深上重切列数，而是在宽深互换的占地矩形上交换行列计数排布（旋转后的行数为未旋转时的列数），并对两种排布应用相同的单成员抖动偏移。网格与抖动先在 `+z` 局部朝向生成，再随编队部署朝向整体旋转：蓝方主战区不旋转，红方旋转 `180°`，左侧翼朝向 `+x`，右侧翼朝向 `-x`。抖动常量、成员随机数流、更新顺序与录制编号分配属于内核契约，见 [`architecture.md`](../simulation/architecture.md) 与 [`mcfr.md`](../mcfr/mcfr.md#身份编号与平局规则)。

---

### 建筑单文件 `rules/entities/structures/<structure>.json`

建筑以 `kind` 区分两类形态：

#### 1. 基地能量塔（`kind: "tower"`）

由 `rules/world.json` 的 `tower_slots` 索引并在每张地图的 `rules/maps/<map>.json` 中声明具体落点与注册顺序：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `kind` | `"tower"` | 固定标记。 |
| `footprint` | `{ width, depth }` | 占地尺寸（米）。 |
| `local_position` | `{ x, y }` | 蓝方视角基准坐标（用于布局与 UI 定位）。 |
| `max_life` | `i64` | 0 级基础生命值（升级加成读取 `world.json` 的 `tower_levels`）。 |
| `exp` | `i64` | 被摧毁时提供的经验值。 |
| `radius` | 小数（米） | 碰撞与受击半径。 |
| `collision_enabled` | `bool` | 是否启用碰撞。 |

#### 2. 可部署防御建筑（`kind: "fortification"`）

承载城墙与炮台类建筑：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `kind` | `"fortification"` | 固定标记。 |
| `footprint` | `{ width, depth }` | 整体部署占地（米）。 |
| `segment_offsets` | `f64[]` | 多段建筑沿横轴的相对偏移列表（米）。 |
| `recovers`、`sell_supply` | `i32` | 回收与出售返还补给。 |
| `count` | `u32` | 单次部署生成的建筑段数。 |
| `max_life`、`durability`、`exp` | 整数 | 单段最大生命、耐久（`-1` 表示无限）与掉落经验。 |
| `block_width`、`space`、`grid_column_count`、`grid_row_count`、`real_row_count` | 整数 | 网格与阻挡排布参数。 |
| `rotate_speed` | 小数（度/秒） | 炮塔转向速度。 |
| `collider_priority`、`default_visibility` | 整数 | 寻路碰撞优先级与初始可见性。 |
| `radius`、`path_radius` | 小数（米） | 受击半径与寻路避障半径（十进制米，经向零截断量化为 Q32.32）。 |
| `special_damage_reduce_rate` | 小数 | 特殊减伤倍率。 |
| `has_durability`、`can_be_bought`、`can_be_sold`、`affected_by_tower_buff`、`enable_search_target`、`quick_search_target` | `bool` | 建筑行为标志。 |
| `skill_slots` | `Map<slot_id, SkillSlotSpec>` | 可选（炮台类建筑声明至多 1 个 `role: "main"` 槽位，内联 `skill`，受 [`skills.md`](skills.md#防御建筑宿主约束) 白名单约束）。 |

---

### 装置单文件 `rules/entities/contraptions/<contraption>.json`

按 `category` 标记联合区分三类战场装置，全部空间与时间参数采用可读十进制（米、秒、倍率）：

- **`category: "shield"`**：`supply`、`energy`（护盾总能量）、`radius`（米）、`area_shape`（`"circle"`）。
- **`category: "missile"`**：`supply`、`count`、`damage`、`max_life`、`trigger_range`（米）、`splash_radius`（米）、`speed`（米/秒）、`interceptible`（bool）、`can_attack_structures`（bool）、`area_shape`、可选 `buff`（[`BuffSpec`](skills.md#共享结构定义)）。
- **`category: "interceptor"`**：`supply`、`footprint`、`max_life`、`exp`、`slot_size`、`path_radius`、`collider_priority`、`area_shape`、`intercept`（`{ attack, range_min, range_max, prepare_time, interval, cooling_time, rise_interval, decline, lower_limit, rise, probability }`）。

---

## 规范形式

- 每个实体文件名为 `<slug>.json`，`slug` 全包同类别内唯一；
- 单位内 `skill_slots` 按 `order` 升序排列，`technologies` 按 `tech_slug` 字典序排列；
- 等级索引数组从 Lv1 起升序排列；炮口 `indices` 与 `arcs` 严格保持硬件声明顺序；
- 所有可选布尔字段值为 `false` 时省略（`deployable`、`has_body` 与防御建筑显式标志除外）；所有量纲采用米、秒、度与无量纲小数倍率。

---

## 排除字段

- **实体数字 ID 与展示文案**：不包含 `id`、`localization` 或展示用 `name`（分别归 `compat/native_ids.json` 与 `assets/i18n/`）；
- **冗余或无效三态字段**：不保留恒为 `false` 的旧式 `independent_aim` 字段及旧版顶层内联 `attack` / `extra_weapons` / `main_skill`；
- **运行时状态与修正折叠**：布局、科技、装备、专精与增益在运行时动态叠加，不预先折叠至底盘基线；
- **内核算法细节**：时钟步长、Q32.32 运算顺序、随机数流与身份分配算法归模拟器内核私有。

---

## 待决问题

无。
