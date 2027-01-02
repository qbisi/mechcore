# MCFR 规范（格式 0.31.0）

## 范围

本契约定义 **MCFR（MechCore Combat Fight Recording）** 的权威逻辑与物理格式，包括：

- ZIP 容器成员集、录制元数据（`meta.json`）、内嵌布局（`layout.json`）与实体清单（`identities.json`）的规范结构；
- 帧索引（`ticks.parquet`）、逐帧状态表、迁移事件表（`events.parquet`）与战斗结算（`Settlement`）的完整 Schema、类型、可空性与枚举标签；
- 使同一场战斗在不同来源录制中严格等价的源中立身份编号、规范形式、BLAKE3 内容哈希与入哈希准入规则；
- 写入器原子发布保证与读取器 fail-closed 校验契约。

```text
format = "0.31.0"
hash_profile = "30"
```

容器格式由 `0.30.0` 升级至 `0.31.0` 仅反映内嵌 `layout.json` 切换为 Layout v2（物理 `map`、席位 `sides`、统一 `modifiers`、`tactics` 与根级 `structure_levels`）；逐帧战斗表、`identities.json`、结算结构以及 `hash_profile = "30"`（含域标签 `content-tick-0.30.0` / `content-result-0.30.0` 与 `hashed-content.txt`）保持逐比特不变。读取器严格要求 `meta.json.format == "0.31.0"`，拒绝旧版 `0.30.0` 归档。

录制中的实体类型与语义字段对齐运行时加载的 [`ModPack`](../modpack/pack.md)（`rules/` 及可选 `compat/native_ids.yaml`）。任意遵循本格式契约与哈希剖面的生产者均可产出等价录制。

与兄弟规范的分工：

- [`stream.md`](stream.md)：定义单回合战斗帧在模拟器、外部实时录制器与归档读取器之间向各类下游消费者（归档写入器、哈希校验器、时间轴投影器与流式观察器）传输的 `FrameStream` / `FrameSink` 接口契约；
- [`layout.md`](../document/layout.md)：定义战斗起始布局的语义、合法性校验与阵营局部坐标系（本文仅规定其在容器内以 `layout.json` 嵌入的规范表示）；
- [`fight.md`](../document/fight.md)：定义战斗文档、`<profile>:<result>` 形式的轨迹钉住引用，以及容器外的战斗结局（`FightOutcome`，与原生 `Settlement` 的边界与投影契约见[与战斗结局（`FightOutcome`）的边界与投影契约](#与战斗结局fightoutcome的边界与投影契约)）；
- [`cli.md`](../mechcore/cli.md)：定义 `query`、`diff`、`verify`、`convert` 等消费端契约。

本文档只定义一种内容哈希，覆盖完整时间轴与战斗结算。两份录制代表同一场战斗，当且仅当每一帧的每一已入哈希字段与最终结算完全一致；内容哈希按[入哈希准入条件](#入哈希准入条件)逐字段纳管。

---

## 容器结构

一个 `.mcfr` 文件是仅使用 **STORE（无压缩）** 方式的 **ZIP64** 归档，容器成员集合与排列顺序固定：

```text
recording.mcfr
├── meta.json
├── layout.json
├── identities.json
├── ticks.parquet
├── units.parquet
├── rebirths.parquet
├── projectiles.parquet
├── buildings.parquet
├── shields.parquet
├── terrains.parquet
├── statistics.parquet
├── formations.parquet
└── events.parquet
```

从 `units.parquet` 到 `events.parquet` 的九张逐帧表仅在包含至少一行数据时写入容器；空表不写入，读取器将缺席表视为空表。四个根级必需成员（`meta.json`、`layout.json`、`identities.json`、`ticks.parquet`）恒存在。

| 成员路径 | 必需 | 逻辑内容 | 覆盖时间 | 物理编码 |
| --- | --- | --- | --- | --- |
| `meta.json` | 是 | 录制级元数据（版本、生产者、回合上下文、战斗结算与汇总哈希） | 整场录制 | Canonical JSON |
| `layout.json` | 是 | 规范紧凑战斗起始布局（含解析后的显式物理 `map`、非零 `seed`、`round` 与显式 `game_build`） | 整场录制 | Canonical JSON |
| `identities.json` | 是 | 不可变实体来源、编队成员槽位与跨表归属清单 | 整场录制 | Canonical JSON |
| `ticks.parquet` | 是 | 纯 2 列逐帧摘要表（`tick`、`tick_hash`） | `T(0)..T(n)` | Parquet（ZSTD） |
| `units.parquet` | 否 | 存活 `FightMech` 的完整逐帧状态 | `S(0)..S(n)` | Parquet（ZSTD） |
| `rebirths.parquet` | 否 | 阵亡后处于复活等待任务中的单位逐帧状态 | `S(0)..S(n)` | Parquet（ZSTD） |
| `projectiles.parquet` | 否 | `ProjectileSystem` 中全部飞行投射物的逐帧状态 | `S(0)..S(n)` | Parquet（ZSTD） |
| `buildings.parquet` | 否 | 双方存活双塔、防御建筑与拦截器装置的逐帧状态 | `S(0)..S(n)` | Parquet（ZSTD） |
| `shields.parquet` | 否 | `AdvancedEnergyShieldSystem` 全集中的战场护盾逐帧状态 | `S(0)..S(n)` | Parquet（ZSTD） |
| `terrains.parquet` | 否 | `RangeItemSystem` 中的动态战场地形及其受影响单位列表 | `S(0)..S(n)` | Parquet（ZSTD） |
| `statistics.parquet` | 否 | 原生 `BattleStatisticManager` 当回合累计战损与击杀统计 | `S(0)..S(n)` | Parquet（ZSTD） |
| `formations.parquet` | 否 | 原生 `MechTeam` 的逐帧经验与经验槽上限 | `S(0)..S(n)` | Parquet（ZSTD） |
| `events.parquet` | 否 | 帧内严格有序的离散迁移事件流 | `E(1)..E(n)` | Parquet（ZSTD） |

物理封装、压缩与行组布局详见[物理编码与非规范写入提示](#物理编码与非规范写入提示)。

时间轴定义为：

```text
T(0) = { S(0), E(0) = [], tick_hash(0) }
T(t) = { S(t), E(t), tick_hash(t) },  1 <= t <= n
S(0) = 进入战斗（开战重置朝向、预索敌与入战初始化完成后、首次逻辑推进前）的完整世界状态
S(1) = 第一次原生逻辑推进完成后的完整世界状态
```

逐帧状态快照与逐帧摘要从第 `0` 帧（`S(0)`）开始覆盖 `0..=n`，其中 `E(0)` 恒为空且不写入 `events.parquet`；迁移事件表仅存储 `E(1)..E(n)`。`meta.json` 中的 `tick_count` 为战斗逻辑推进总帧数（`1..=n`），合法录制满足 `tick_count >= 1`、`terminal_tick == tick_count`，且 `ticks.parquet` 总行数恒等于 `tick_count + 1`（覆盖 `0..=terminal_tick`）。

### 规范 JSON 成员通用约定

容器根目录下的三个 JSON 成员（`meta.json`、`layout.json`、`identities.json`）均采用 **Canonical JSON** 编码并共享以下约束：

- 编码为 UTF-8 无 BOM、不含 `\r`、采用 JCS 字典序键且无多余空白；读取器按规范重序列化结果校验字节等价性；
- `meta.json` 与 `layout.json` 单文件大小均须位于 `1..=1,048,576` 字节（`1 MiB`）之内；`identities.json` 须非空且随战斗实体规模线性增长，不设固定 1 MiB 上限；
- 除 `meta.json.settlement` 参与 `result_hash` 外，三个 JSON 成员的其余内容均不参与内容哈希（见[内容哈希](#内容哈希)），其一致性由读取器交叉校验保证。

### 内嵌布局（`layout.json`）

`layout.json` 遵循[规范 JSON 成员通用约定](#规范-json-成员通用约定)，承载该场战斗的规范紧凑起始布局，语义与校验规则完全遵循 [`layout.md`](../document/layout.md)：

- 顶层 `kind` 固定为 `"layout"`；
- `map` 必填且为解析后的非空物理地图 slug（写入器在源布局省略 `map` 时按目录默认物理地图补齐，实时战果与归档回读保持一致）；
- `seed` 必填且为最终解析得到的非零 `i32`（拒绝缺失或 `0`）；
- `round` 必填且必须与 `meta.json` 中的 `durable_context.combat_round` 相等；
- `game_build` 显式写出，标明该布局所依据的构建目录；
- 严格采用紧凑形态，**不包含** `layout --expanded` 的只读衍生 `sub_effects` 浮点展开字段，省略与 [`layout.md#规范形式`](../document/layout.md#规范形式) 默认值等价的可选字段；
- 按容器版本对应的布局契约读写。归档 Layout v2 保留 `sides` 与根级 `structure_levels` 的原始规范顺序及字节语义，不将旧版实例等级隐式解释为类型 Perk。采用[分组 Perk 布局](../document/layout.md#规范形式)的编码必须与旧版可区分，席位直接位于根级，紧凑形式省略同名 `team`。下文的 `sides.<slot>` 表示归档 v2 的席位路径，在顶层席位布局中读取 `<slot>`。归档中的队伍编号、实体身份和事件顺序保持各版本自身的约定。任何版本的 `tactics` 释放均严格保序。

`layout.json` 服务于自包含回放、`mechcore verify`、导出与元数据校验；外部 CLI 仍支持 YAML 布局文档读写。

---

## 实体清单（`identities.json`）

`identities.json` 遵循[规范 JSON 成员通用约定](#规范-json-成员通用约定)，一次性记录整场战斗中所有跨帧不变的实体元数据、部署槽位与因果来源索引，免除下游消费者重复解析布局或按坐标距离启发式反推实体归属；作为容器权威索引，读取器在打开容器时校验其结构与跨表交叉一致性。

顶层固定包含且仅包含以下 **7 个键**（按字母序排列；无条目时写为空数组 `[]`，不省略键）：`buildings`、`formations`、`missiles`、`shields`、`skills`、`terrains`、`units`。

```json
{
  "buildings": [
    {
      "building_type_id": 1,
      "kind": "tower",
      "members": [1],
      "name": "energy_tower",
      "team_id": 0
    },
    {
      "building_type_id": 2,
      "kind": "tower",
      "members": [2],
      "name": "research_center",
      "team_id": 0
    },
    {
      "building_type_id": 3,
      "construction_index": 0,
      "kind": "construction",
      "members": [3, 4, 5, 6, 7],
      "name": "defensive_wall",
      "recorder_id": 3,
      "team_id": 0
    },
    {
      "building_type_id": 3,
      "contraption_index": 0,
      "kind": "interceptor",
      "members": [8],
      "name": "interceptor",
      "team_id": 0
    }
  ],
  "formations": [
    {
      "formation_id": 1,
      "level": 1,
      "members": [1, 2, 3, 4],
      "name": "steel_ball",
      "placement_index": 0,
      "team_id": 0,
      "unit_type_id": 8
    }
  ],
  "missiles": [
    {
      "contraption_index": 1,
      "projectile_id": 12,
      "team_id": 0
    }
  ],
  "shields": [
    {
      "contraption_index": 2,
      "shield_id": 1,
      "source_kind": "contraption",
      "team_id": 0
    },
    {
      "layout_ordinal": 0,
      "shield_id": 2,
      "source_kind": "commander_skill",
      "team_id": 0
    },
    {
      "shield_id": 3,
      "skill_id": 2,
      "source_kind": "commander_skill",
      "team_id": 0
    },
    {
      "owner": { "id": 1, "kind": "unit" },
      "shield_id": 4,
      "source_kind": "owner_advanced",
      "team_id": 0
    },
    {
      "owner": { "id": 2, "kind": "unit" },
      "shield_id": 5,
      "source_kind": "spawned_temporary",
      "team_id": 0
    }
  ],
  "skills": [
    {
      "layout_ordinal": 1,
      "name": "orbital_javelin",
      "positions": [{ "x": 0, "y": 0, "z": 214748364800 }],
      "skill_id": 1,
      "skill_type_id": 300007,
      "team_id": 0,
      "trigger_tick": 45
    },
    {
      "layout_ordinal": 2,
      "name": "shield_airdrop",
      "positions": [{ "x": 0, "y": 0, "z": -429496729600 }],
      "skill_id": 2,
      "skill_type_id": 800001,
      "team_id": 0,
      "trigger_tick": 45
    },
    {
      "layout_ordinal": 3,
      "name": "underground_threat",
      "positions": [{ "x": 429496729600, "y": 0, "z": 429496729600 }],
      "skill_id": 3,
      "skill_type_id": 1200001,
      "team_id": 0,
      "trigger_tick": 22
    }
  ],
  "terrains": [
    {
      "origin": { "kind": "standing_oil", "layout_ordinal": 0, "sub_index": 2 },
      "team_id": 1,
      "terrain_id": 1,
      "terrain_type": "oil"
    },
    {
      "origin": {
        "ignited_by": { "id": 1, "kind": "unit" },
        "kind": "ignited_oil",
        "oil_origin": { "kind": "standing_oil", "layout_ordinal": 0, "sub_index": 2, "team_id": 1 }
      },
      "team_id": 0,
      "terrain_id": 2,
      "terrain_type": "fire"
    }
  ],
  "units": [
    {
      "level": 1,
      "origin": { "formation_id": 1, "kind": "deployed" },
      "original_team_id": 0,
      "unit_id": 1,
      "unit_type_id": 8
    },
    {
      "level": 1,
      "origin": { "formation_id": 1, "kind": "deployed" },
      "original_team_id": 0,
      "unit_id": 2,
      "unit_type_id": 8
    },
    {
      "level": 1,
      "origin": { "formation_id": 1, "kind": "deployed" },
      "original_team_id": 0,
      "unit_id": 3,
      "unit_type_id": 8
    },
    {
      "level": 1,
      "origin": { "formation_id": 1, "kind": "deployed" },
      "original_team_id": 0,
      "unit_id": 4,
      "unit_type_id": 8
    },
    {
      "level": 1,
      "origin": { "kind": "summon", "skill_id": 3 },
      "original_team_id": 0,
      "unit_id": 5,
      "unit_type_id": 10
    },
    {
      "level": 1,
      "origin": { "cause": "death_split", "kind": "produced", "parent_unit_id": 1 },
      "original_team_id": 0,
      "unit_id": 6,
      "unit_type_id": 10
    }
  ]
}
```

> 所有 `*_type_id` 均为当前加载 [`ModPack`](../modpack/pack.md)（`rules/` 及可选 `compat/native_ids.yaml`）中的整数实体类型 ID，不另建私有类型编号空间。

### 各节结构与不变式

1. **`buildings[]`**（按 `min(members)` 严格升序）：
   - 统一覆盖所有已进入 `buildings.parquet` 或 `building_destroyed` 事件的阵营建筑实体，按部署对象归组（不含地图中立水晶，见[建筑](#建筑buildingsparquet)）。
   - 每条记录通过非空数组 `members: [u64]` 列出该部署对象对应的全部 `building_id`：双塔、单节建筑与拦截器长度为 `1`；多节建筑（如 5 节 `defensive_wall`）严格按原生 `FightConstruction.constructionChildIndex`（`0..k-1`）排列。
   - 按 `kind` 区分三种形态：
     - `tower`：`{ building_type_id: u32, kind: "tower", members: [u64], name: "energy_tower" | "research_center", team_id: u32 }`；
     - `construction`：`{ building_type_id: u32, construction_index: i32, kind: "construction", members: [u64, ...], name: string, recorder_id: u64, team_id: u32 }`，其中 `construction_index` 引用 `layout.json` 对应阵营 `constructions[].index`，`recorder_id` 恒等于 `min(members)` 并与 `statistics.parquet` 中 `recorder = construction` 的 `recorder_id` 精确对齐；
     - `interceptor`：`{ building_type_id: u32, contraption_index: i32, kind: "interceptor", members: [u64], name: "interceptor", team_id: u32 }`，其中 `contraption_index` 引用 `layout.json` 对应阵营 `contraptions[].index`。
   - 不变式：所有条目的 `members` 互不相交，其并集等于录制中出现的全部 `building_id`。

2. **`formations[]`**（按 `formation_id` 严格升序）：
   - **仅包含开局部署的原生 `MechTeam`**（`formation_id = 1..=D`），与 `formations.parquet`、`Settlement.formations` 及 `statistics.parquet`（`recorder = formation`）严格 1:1 对应。
   - 字段：`{ formation_id: u64, level: u32, members: [u64, ...], name: string, placement_index: i32, team_id: u32, unit_type_id: u32 }`。
   - `placement_index` 为该编队在 `layout.json` 对应阵营 `units[].index` 中的稀疏部署索引（原生 `CardElement` 索引）。
   - `members` 按原生 `MechTeam.GetMechIndex`（`0..k-1`）严格排列。在四种部署主朝向（蓝方主区 `0°`、世界左侧翼 `90°`、红方主区 `180°`、世界右侧翼 `270°`）与 `rotated: false | true` 下，该序列精确等价于抖动前编队网格中“面向前进方向从前排最左到后排最右”的槽位顺序。

3. **`missiles[]`**（按 `projectile_id` 严格升序）：
   - 稀疏记录本场战斗中实际触发发射的哨兵导弹（`contraptions` 中 `name == "missile"`）。
   - 字段：`{ contraption_index: i32, projectile_id: u64, team_id: u32 }`，对应原生 `FightProjectile.dataSource` 指向的 `FightLandMine` 及其部署索引。

4. **`shields[]`**（按 `shield_id` 严格升序）：
   - 覆盖录制中出现过的全部战场护盾，按 `source_kind` 区分来源关联：
     - `contraption`：`{ contraption_index: i32, shield_id: u64, source_kind: "contraption", team_id: u32 }`；
     - 本回合空投 `commander_skill`：`{ shield_id: u64, skill_id: u64, source_kind: "commander_skill", team_id: u32 }`（引用 `skills[].skill_id`）；
     - 跨回合滞留 `commander_skill`：`{ layout_ordinal: u32, shield_id: u64, source_kind: "commander_skill", team_id: u32 }`（引用 `layout.json` 对应阵营席位 `sides.<slot>.tactics` 的 0-based 数组下标，计入滞留与本回合释放条目；与 `skill_id` 严格互斥）；
     - `owner_advanced`：`{ owner: ObjectRef, shield_id: u64, source_kind: "owner_advanced", team_id: u32 }`；
     - `spawned_temporary`：`{ owner: ObjectRef, shield_id: u64, source_kind: "spawned_temporary", team_id: u32 }`。

   - 仅当装置或战场技能护盾（`contraption` 或 `commander_skill`，含滞留盾）在整场录制中从未出现于 `shields.parquet` 时，上述记录须额外包含 `initial_max_energy: i32`，值为创建时原生 `GetMaxEnergy()` 的正整数结果。其余记录禁止该键。

5. **`skills[]`**（按 `skill_id` 严格升序）：
   - 覆盖 `layout.json` 双方席位 `sides.<slot>.tactics` 中的全部**本回合战斗释放条目**（带 `positions` 者；不含早先回合的 `standing` 滞留条目；`layout_ordinal` 为该条目在 `tactics` 数组含滞留条目在内的 0-based 下标）。
   - `skill_id` 按[身份编号与平局规则](#身份编号与平局规则)从 `1` 起连续分配。
   - 字段：`{ layout_ordinal: u32, name: string, positions: [QVec3, ...], skill_id: u64, skill_type_id: u32, team_id: u32, trigger_tick: u32 | null }`。
   - `positions` 为世界坐标系 Q32.32 `QVec3` 数组（单点技能长度 1，线式技能 `[起点, 终点]` 长度 2，`mobile_beacon` / `mobile_beacon_card` 长度 3），保持声明顺序。
   - `trigger_tick` 为该技能首个子效果在战斗中落地结算的逻辑帧（即最早一条 `battle_skill_resolved` 的 `tick`）；若战斗结束前尚未落地，或该技能为开战前生效的路径技能（`mobile_beacon` / `mobile_beacon_card`），则为 `null`。

6. **`terrains[]`**（按 `terrain_id` 严格升序）：
   - 覆盖录制中出现过的全部动态地形来源。
   - 字段：`{ origin: TerrainOrigin, team_id: u32 | null, terrain_id: u64, terrain_type: TerrainType }`（`terrain_type` 使用枚举名字符串，如 `"fire"`、`"oil"`、`"acid"`）。
   - `origin` 按 `kind` 区分四种形态：
     - `{ kind: "battle_skill", skill_id: u64, sub_index: u32 }`（本回合地形战场技能生成的地块，`sub_index` 为 `0`-based 子效果下标）；
     - `{ kind: "standing_oil", layout_ordinal: u32, sub_index: u32 }`（跨回合滞留油田地块，`layout_ordinal` 指向 `layout.json` 对应阵营席位 `sides.<slot>.tactics` 含滞留条目在内的 0-based 下标，`sub_index ∈ 0..count`，标准 1v1 `sticky_oil_bomb` 为 `0..=6`）；
     - `{ kind: "unit", owner: ObjectRef }`（由单位技能或死亡效果直接留下的地形，如火焰、酸液、沙雾 `fog_sand`）；
     - `{ ignited_by: ObjectRef, kind: "ignited_oil", oil_origin: OilOrigin }`（由油田被引燃转换而成的火焰地形，同时保留引燃者 `ignited_by` 与原油田来源 `oil_origin`：`ignited_by` 合法类型为 `unit`（单位火伤引燃）、`battle_skill`（战场技能引燃）或 `terrain`（相邻火焰地形连锁引燃，直接引用触发连锁引燃的相邻火焰 `terrain(terrain_id)`）；`OilOrigin` 为单位额外武器铺油的 `{ kind: "unit", owner: ObjectRef }`、本回合释放的 `{ kind: "battle_skill", skill_id: u64, sub_index: u32 }` 或 `{ kind: "standing_oil", layout_ordinal: u32, sub_index: u32, team_id: u32 }`）。嵌套的 `team_id` 为原油田的部署阵营，与 `layout_ordinal`、`sub_index` 一起定位原油田。外层 `team_id` 为火焰所属阵营，两者可不同。未引燃的滞留油田直接使用外层阵营。

7. **`units[]`**（按 `unit_id` 严格升序）：
   - 完整覆盖 `units.parquet`、`rebirths.parquet` 与 `unit_created` 事件中出现过的每一个 `unit_id`（含开局部署、动态召唤/生产/分裂/复制，以及同帧创建并阵亡而未进入任何状态快照的单位），保留唯一不可变记录。
   - 字段：`{ level: u32, origin: UnitOrigin, original_team_id: u32, unit_id: u64, unit_type_id: u32 }`。
   - 仅当战场技能召唤单位（`summon`）整场从未进入 `units.parquet` 时，须额外包含 `initial_max_life: i32`，值为原生 `GetMaxLife()` 的正整数结果。已进入空投伤害处理的单位取入场加成生效后、首次落地伤害结算前的值。尚在等待入场的单位取创建时的值。其余记录禁止该键。
   - `origin` 按 `kind` 区分三种形态：
     - `{ formation_id: u64, kind: "deployed" }`（开局部署单位，必与 `formations[formation_id].members` 互为双射，且 `original_team_id`、`unit_type_id`、`level` 与对应编队一致）；
     - `{ kind: "summon", skill_id: u64 }`（战场技能召唤出的单位，`skill_id` 引用 `skills[]`）；
     - `{ cause: "production" | "death_split" | "buff_summon", kind: "produced", parent_unit_id: u64 }`（单位衍生出的单位：`production` 对应产兵创建器、`death_split` 对应自身死亡分裂 `DeadSummonTech`、`buff_summon` 对应增益死亡召唤 `IBEC_DeadSummon`，其中 `parent_unit_id` 为宿主单位或施加该增益的来源单位 `buff.source`）。

这两个初始上限仅用于展开战报。它们随身份清单独立比对，不参与内容哈希。已有快照的对象只取快照值，禁止用累计伤害估算上限。

---

## 录制元数据（`meta.json`）与帧索引（`ticks.parquet`）

### 文件元数据

`meta.json` 遵循[规范 JSON 成员通用约定](#规范-json-成员通用约定)，以原生 JSON 字段直接承载全部录制级元数据（禁止将 `durable_context` 或 `settlement` 二次转义为 JSON 字符串）。顶层固定包含且仅包含以下 **9 个键**（按字母序排列）：

```json
{
  "durable_context": {
    "combat_round": 3,
    "logic_step": { "denominator": 20, "numerator": 1 },
    "time_units_per_second": 2000
  },
  "format": "0.31.0",
  "game_build": "<compat_build>",
  "hash_profile": "30",
  "producer": "game",
  "result_hash": "0000000000000000000000000000000000000000000000000000000000000000",
  "settlement": {
    "formations": [
      {
        "experience": 644245094400,
        "formation_id": 1,
        "max_experience": 4294967296000,
        "team_id": 0
      }
    ],
    "teams": [
      {
        "retained_contraptions": [0, 2],
        "score": 400,
        "team_id": 0
      },
      {
        "retained_contraptions": [],
        "score": 0,
        "team_id": 1
      }
    ]
  },
  "terminal_tick": 420,
  "tick_count": 420
}
```

| 字段 | JSON 类型与取值 | 含义 |
| --- | --- | --- |
| `durable_context` | 对象（`DurableContext`） | 单回合内恒定的时间步与回合上下文 `D` |
| `format` | 字符串，固定 `"0.31.0"` | 物理容器与逻辑契约版本（`MCFR_FORMAT`） |
| `game_build` | 非空 UTF-8 字符串 | 录制所依据的规则包兼容构建标识（对齐当前加载 `ModPack` 的 `compat_build`） |
| `hash_profile` | 字符串，固定 `"30"` | 内容哈希剖面编号（`HASH_PROFILE`），独立于 `format` |
| `producer` | 字符串，`"game"` 或 `"simulator"` | 录制生产者：原生游戏或本仓库模拟器 |
| `result_hash` | 字符串，64 位小写十六进制 | 全部 `tick_hash` 与 `settlement` 的有序汇总摘要（BLAKE3） |
| `settlement` | 对象（`Settlement`） | 战斗退出清理后的完整原生结算（参与 `result_hash`，详见[战斗结算（`Settlement`）](#战斗结算settlement)） |
| `terminal_tick` | 整数 `u32` | 确认终止逻辑帧号，连续时间轴上恒等于 `tick_count` |
| `tick_count` | 整数 `u32` | 战斗逻辑推进总帧数（从 `T(1)` 至 `T(terminal_tick)`，须 `>= 1`；不含 `T(0)`，故 `ticks.parquet` 含 `tick_count + 1` 行） |

### `DurableContext`

| 字段 | 类型与约束 | 含义 | 原生来源 |
| --- | --- | --- | --- |
| `combat_round` | `u32 > 0` | 战斗回合号 | `CurrentMatch.get_RoundCount()` |
| `logic_step` | `Rational { denominator: u32, numerator: u32 }`（均 `> 0`） | 单逻辑帧步长（秒） | 真机录制端固定为 `1/20` |
| `time_units_per_second` | `u32 > 0` | 原生离散时间密度 | 构建固定为 `2000` |

`match_seed` 不重复写入 `meta.json` 的 `durable_context`。写入器校验调用方传入种子与 `layout.json.seed` 一致；读取器从 `layout.json.seed` 恢复公开的 `DurableContext.match_seed`。

`producer` 区分权威游戏证据（`game`）与模拟器计算产物（`simulator`）；二者对齐同一场战斗时产出完全相同的时间轴与哈希。

### 帧索引（`ticks.parquet`）

`ticks.parquet` 是纯粹的 2 列逐帧摘要表，承载从 `T(0)` 至 `T(terminal_tick)` 的每帧内容哈希摘要，总行数必须等于 `meta.json.tick_count + 1`。

| 列名 | Parquet / Arrow 类型 | 可空 | 含义 |
| --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号，合法序列严格为 `0..=terminal_tick` |
| `tick_hash` | `FIXED_LEN_BYTE_ARRAY(32)` | 否 | 第 `tick` 帧 `S(t)` 与 `E(t)` 的原始 32 字节 BLAKE3 摘要（`t = 0` 时 `E(0)` 恒为空） |

---

## 公共类型与枚举标签

空间坐标、半径、边界尺寸、速度与朝向均使用原生 **Q32.32** 有符号 64 位定点数原始整数（`INT64`）：

```text
real_value = raw / 2^32
```

长度、位置、半径与建筑尺寸单位为**米**，速度单位为**米/秒**，旋转角度单位为**度**（左手 Y 轴朝上平面：`0°` 指向 `+z`，顺时针 `+90°` 指向 `+x`）。

```text
QVec3     = { x: i64, y: i64, z: i64 }           // Parquet: 3 个 required INT64 子列
QPlanar   = { x: i64, z: i64 }                   // Parquet: 2 个 required INT64 子列
QPose     = { position: QVec3, rotation: i64 }   // JSON 结构体；Parquet 展平详见 units.skills
GaugeI32  = { current: i32, maximum: i32 }       // Parquet: 2 个 required INT32 子列（保留原生有符号值）
Rational  = { numerator: u32, denominator: u32 } // 分子与分母均须 > 0
ObjectRef = { kind: ObjectKind, id: u64 }        // Parquet: kind (UINT8 required), id (UINT64 required)
```

每个 `ObjectKind` 命名空间以及原生编队 `formation_id` 命名空间均独立从 `1` 开始连续递增编号，生命周期内稳定不变，`0` 恒为非法 ID。

所有枚举在 Parquet 中以无符号 8 位整数（`UINT8`）编码，在 Canonical JSON 中以 `snake_case` 字符串编码：

| 枚举类型 | Parquet 整数标签与名称 |
| --- | --- |
| `ObjectKind` | `0=unit`, `1=projectile`, `2=building`, `3=shield`, `4=terrain`, `5=battle_skill` |
| `Domain` | `0=ground`, `1=air` |
| `MotionState` | `0=idle`, `1=moving`, `2=attacking`, `3=stopped`, `4=transitioning` |
| `Visibility` | `0=normal`, `1=disappear`, `2=stealth`, `3=hide` |
| `BuffDataKind` | `0=buff`, `1=technology` |
| `SkillMachineState` | `0=idle`, `1=prepare`, `2=attack`, `3=cooling`, `4=reloading`, `5=lock` |
| `AttackPhase` | `0=before`, `1=attacking`, `2=after` |
| `RebirthAction` | `0=standing`, `1=following`, `2=rebirthing` |
| `ShieldSourceKind` | `0=contraption`, `1=commander_skill`, `2=owner_advanced`, `3=spawned_temporary` |
| `ShieldRoundPolicy` | `0=destroy_at_round_end`, `1=reset_to_max`, `2=retain_state` |
| `TerrainType` | `0=fire`, `1=oil`, `2=fog`, `3=acid`, `4=recovery_zone`, `5=fog_sand` |
| `RecorderKind` | `0=formation`, `1=construction`, `2=unit` |
| `EventKind` (`events.type`) | `0=projectile_released`, `1=projectile_removed`, `2=damage`, `3=unit_created`, `4=unit_died`, `5=building_destroyed`, `6=unit_team_changed`, `7=shield_created`, `8=shield_destroyed`, `9=terrain_created`, `10=terrain_removed`, `11=healing`, `12=buff_applied`, `13=buff_removed`, `14=battle_skill_resolved` |
| `UnitDeathReason` (`events.reason`, `unit_died`) | `0=combat`, `1=suicide`, `2=dominion_core` |
| `BuildingDestroyedReason` (`events.reason`, `building_destroyed`) | `0=combat`, `1=team_defeated` |
| `ShieldDestroyedReason` (`events.reason`, `shield_destroyed`) | `0=energy_depleted`, `1=owner_destroyed`, `2=round_end`, `3=scripted`, `4=unknown` |
| `TerrainRemovedReason` (`events.reason`, `terrain_removed`) | `0=time_expired`, `1=round_expired`, `2=grid_depleted`, `3=cleared`, `4=unknown` |
| `BuffRemovedReason` (`events.reason`, `buff_removed`) | `0=expired`, `1=removed`, `2=team_changed`, `3=technology_disabled`, `4=cleared`, `5=unknown` |

---

## 逐帧状态表

### 单位（`units.parquet`）

每行对应一个存活 `LiveUnitState`。真机录制端遍历各阵营 `FightTeam.GetMeches()` 并采集所有满足 `FightMech.IsAlive()` 的对象，按 `(tick, unit_id)` 升序存储。单位阵亡后即离开本表（若进入复活任务则转入 `rebirths.parquet`），其死亡事实由 `unit_died` 事件记录。

| 列名 | Parquet / Arrow 类型 | 可空 | 含义 | 原生来源 |
| --- | --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号 | 逻辑帧计数器 |
| `unit_id` | `UINT64` | 否 | `ObjectKind::unit` 稳定 ID | [身份编号与平局规则](#身份编号与平局规则) |
| `team_id` | `UINT32` | 否 | 当前所属阵营 | `FightTeam` 控制器索引 |
| `original_team_id` | `UINT32` | 否 | 诞生时原始阵营（终身不变） | 首次采样 `team_id` |
| `formation_id` | `UINT64` | **是** | 原生编队 ID（`1..=D`）；仅当部署单位当前位于 `original_team_id` 时非空，被策反部署单位及所有 `summon`/`produced` 单位恒为 `null` | `FightMech.GetMechTeam()` |
| `unit_type_id` | `UINT32` | 否 | 原生单位类型 ID | `FightMech.GetMechID()` |
| `domain` | `UINT8` (`Domain`) | 否 | 地面或空中 | `FightMech.IsFly()` |
| `position` | `QVec3` | 否 | 世界坐标（Q32.32 米） | `FightTransform.GetPositionInt3D()` |
| `body_rotation` | `INT64` | 否 | 底盘朝向（Q32.32 度） | `FightTransform.GetRotationInt()` |
| `turret_rotation` | `INT64` | 是 | 炮塔朝向（Q32.32 度）；无独立炮塔机甲为 `null` | `FightMech.mechBody` 的 `FightTransform.GetRotationInt()` |
| `velocity` | `QPlanar` | 否 | 水平面速度（Q32.32 米/秒）；垂直分量非零时采集拒绝 | `MotionController` 原生速度 |
| `motion_state` | `UINT8` (`MotionState`) | 否 | 运动状态机当前态，见[单位朝向与瞄准目标](#单位朝向与瞄准目标) | 原生运动状态机 |
| `mech_lock_target` | `ObjectRef` | 是 | 机身锁定目标，见[单位朝向与瞄准目标](#单位朝向与瞄准目标) | `FightMech.lockTarget` |
| `collision_radius` | `INT64` | 否 | 碰撞半径（Q32.32 米） | `FightMech.GetRadius()` |
| `life` | `GaugeI32` | 否 | 当前生命与最大生命 | `GetLife()` / `GetMaxLife()` |
| `active` | `BOOLEAN` | 否 | 当前激活标志 | `get_IsActive()` |
| `targetable` | `BOOLEAN` | 否 | 当前是否为合法攻击目标 | `IsValidTarget(visibility=0)` |
| `visibility` | `UINT8` (`Visibility`) | 否 | 原生可见性状态 | `GetVisibility()` |
| `buffs` | `list<BuffState>` | 否 | 单位持有的全部增益，见下节 | `BuffManager.buffs` |
| `personal_shield` | `PersonalShieldState` | 否 | 单位自身个人护盾，见下节 | `GetEnergyShieldController()` |
| `move_speed` | `INT64` | 否 | 全部修正后的移动速度（Q32.32 米/秒） | `FightMech.GetMoveSpeed()` |
| `skills` | `list<SkillState>` | 否 | 单位持有的全部武器技能，见下节 | `FightMech.GetSkills()` |
| `control` | `ControlState` | 是 | 策反光束作用中的进度 `progress: INT32` 与施控源列表 `sources: list<ObjectRef>`（按原生序）；无策反时为 `null` | `TeamTranslationSystem.translatingDatas` |
| `rebirth_count` | `UINT32` | 是 | 本场已完成复活次数；未复活过写 `null`（永不写 `0`） | `FightMech.rebirthCount` |
| `siege_elapsed` | `INT64` | 是 | 活跃掘进计时（非负 Q32.32 秒）；不在活跃掘进列表时为 `null` | `SiegeModeEffectSystem.siegeModeOwnerDurations[owner]`（仅当 `owner ∈ activeMeches`） |
| `production_lines` | `list<ProductionLineState>` | 否 | 单位自有常驻产兵时钟列表，见下节 | `TeamSupportUnitManager.creators` |

部署编队血缘与槽位次序由 `identities.json` 承载，复活等待单位由 `rebirths.parquet` 承载；省略字段的设计依据见[排除字段](#排除字段)。

#### 活跃掘进计时（`siege_elapsed`）

`siege_elapsed` 仅对位于 `SiegeModeEffectSystem.activeMeches` 中的单位读取，表示自上次发现敌人或收到有效主武器攻击通知以来经过的非负 Q32.32 秒数。活跃值为 `0` 时显式存在而非 `null`；退出掘进后立刻变为 `null`。

#### 单位自有产兵时钟（`production_lines`）

`production_lines` 为非空列表列（无常驻产兵线时为空列表 `[]`），仅覆盖属于 `FightMech` 的 `TeamSupportUnitManager.creators`（不含战场技能临时创建器；非 `FightMech` 归属的常驻创建器按名拒绝）：

| 字段 | Parquet / Arrow 类型 | 可空 | 约束与原生来源 |
| --- | --- | --- | --- |
| `interval_time_counter` | `INT32` | 否 | 非负逻辑帧计数，`SupportUnitCreator.intervalTimeCounter`（在帧末全部模块与死亡回调结束后读取） |
| `source_id` | `INT32` | 否 | `SupportUnitData.GetID()`；同一单位内按 `source_id` 严格升序且无重复，跨阵营转换保持不变 |

#### 增益列表（`buffs`）

每条记录对应 `BuffManager.buffs` 中的一个活跃 `Buff`，**严格保留游戏原生列表顺序**：

```text
BuffState = {
  data        : struct required { kind: UINT8 (BuffDataKind), id: UINT32 },
  source      : ObjectRef nullable,
  source_team : UINT32 required,
  elapsed     : INT32 required,
  duration    : INT32 required,
  step        : INT32 required,
  stacks      : INT32 required
}
```

- `data`：`Buff.data` 的类别与表项 ID。
- `source`：`Buff.source`（原生 `FightActor` 引用）；由战场技能或地形施加的增益在原生层无 `FightActor` 来源，故 `BuffState.source` 保持为 `null`，其技能/地形因果由 `events.parquet` 的 `buff_applied.source` 表达。
- `source_team`：`Buff.sourceTeamController` 所属阵营，即使 `source` 为 `null` 亦恒存在。
- `elapsed`：`Buff.durationTime`（逻辑帧；非叠加态重置时归 `0`）。
- `duration`：`Buff.maxDurationtime`（逻辑帧总时长；叠加态重置时延长）。
- `step`：`Buff.stepTime`（周期效果时钟）。
- `stacks`：`IBEC_AdditiveEffectBuff.additiveStack`（非叠加增益恒为 `0`）。

#### 个人护盾（`personal_shield`）

```text
PersonalShieldState = {
  active  : BOOLEAN required,
  enabled : BOOLEAN required,
  energy  : GaugeI32 required
}
```

读取自 `GetEnergyShieldController()` 的 `IsActive()`、`IsEnable()`、`GetEnergy()` 与 `GetMaxEnergy()`。单位自身个人护盾**与 `shields.parquet` 严格互斥**：不分配 `shield_id`，永不出现在 `shields.parquet` 中。

#### 武器技能（`skills`）

按 `skill_slot` 严格升序记录 `FightMech.GetSkills()` 返回的全部 `FightSkill`（包含主武器、分组单位各子槽位及科技赋予的额外武器槽位）：

```text
SkillState = {
  skill_slot : UINT16 required,             // FightMech.GetSkills() 中的槽位下标
  enabled    : EnabledSkill nullable        // FightSkill.IsEnable() 为假，或单位处于侧翼传送时为 null
}

EnabledSkill = {
  lock_target             : ObjectRef nullable,        // FightSkill.lockTarget
  attack_target           : ObjectRef nullable,        // FightSkill.GetAttackTarget()
  state                   : UINT8 required,            // SkillMachineState (0..=5)
  attack_phase            : UINT8 nullable,            // AttackPhase (0..=2); 无进行中的攻击释放时为 null
  attack_time             : INT32 required,            // FightSkill.attackTime（逻辑帧）
  current_attack_interval : INT32 required,            // FightSkill.GetCurrentAttackInterval()（含错峰抽样的整数逻辑帧）
  attack_count            : INT32 required,            // FightSkill.GetAttackCount()
  perform_count           : INT32 required,            // SkillAttackController.performCount
  attack_range            : INT64 required,            // FightSkill.GetAttackRange()（Q32.32 米）
  splash_range            : INT64 required,            // FightSkill.GetSplashRange()（Q32.32 米，无溅射为 0）
  attack_damage           : INT32 required,            // FightSkill.GetNormalDamage(0)
  weapons                 : list<WeaponState> required // 按 weapon_index 严格升序
}
```

关键语义约束：

- **被禁用技能**：当增益禁用科技并关闭额外武器技能（`FightSkill.IsEnable() == false`）时，仅保留 `skill_slot` 并将 `enabled` 置为 `null`；禁用期间内部计时不进入内容哈希，重新启用当帧起完整恢复记录。
- **侧翼传送单位（`FightMech.IsSuperDeployment`）**：单位尚在传送途中时，其**全部**技能槽位的 `enabled` 一律记为 `null`（无论原生启用标志真假），因为传送中的单位不参与逻辑更新，抵达当帧起完整记录。
- **`attack_phase`**：仅在单次攻击经历前摇（`before`）、释放（`attacking`）或后摇（`after`）期间非空；两次攻击间隙以及同帧瞬时起止的攻击在快照边界均为 `null`。
- **`attack_time` 与 `current_attack_interval`**：`attack_time` 记录自上次攻击开始经过的逻辑帧数；达到当前周期抽样后的整数间隔 `current_attack_interval`（含错峰随机偏移并按步长截断为整数）时触发下一次攻击。
- **`attack_count` 与 `perform_count`**：`attack_count` 为**本次进入攻击状态以来**已发起攻击次数减 `1`，处于攻击状态之外恒为 `-1`（光束递增倍率即按该下标查表）；`perform_count` 为本次进入攻击状态以来完整走完后摇的攻击周期次数，攻击状态之外恒为 `0`。
- **`attack_damage`**：固定读取 `FightSkill.GetNormalDamage(0)`（即第 `0` 阶常规伤害，递增光束亦读取首阶基准而非当前倍率阶）。
- **`weapons` 的逻辑与 Parquet 展平表示**：
  - 在逻辑模型与 Canonical JSON 中，每个挂点元素为 `{ pose: Option<QPose>, weapon_index: i32 }`（键按字节序）；
  - 在 `units.parquet` 的 Arrow/Parquet Schema 中，`pose` 展平为两个直接子列：`weapon_index: INT32 required`、`position: QVec3 nullable`、`rotation: INT64 nullable`；无 `FightTransform` 的武器挂点其 `position` 与 `rotation` **必须同时为 `null` 或同时非 `null`**，禁止单边为空。

#### 单位朝向与瞄准目标

下列四个字段各自回答不同问题，采集时分别直读对应原生对象，绝不相互推演：

| 字段 | 回答的问题 | 所属对象 |
| --- | --- | --- |
| `mech_lock_target` | 单位**机身**朝向并追击哪个目标 | `FightMech` |
| `skills[].enabled.attack_target` | 各条**技能武器**实际开火攻击哪个目标 | `FightSkill` |
| `turret_rotation` | 有独立炮塔的单位其**炮塔**当前瞄准方位 | `FightMech.mechBody` |
| `motion_state` | 机身正在行进、停步攻击、空闲、停止还是处于移动技能过渡中 | `MotionFSM` |

- **`mech_lock_target` 是机身目标**：由机甲自身索敌（或分组技能最近一次分配给槽位的目标）决定；单位在 `moving` 时朝它行进，有独立炮塔的单位在 `attacking` 时保持底盘朝向它。射线上临时挡路的物体不会覆盖机身锁定。
- **`attack_target` 是武器目标**：由所属技能实际交火目标决定，可与 `mech_lock_target` 不同（例如射击挡路建筑或分组武器多槽位分射不同目标）。无独立炮塔的单位其 `body_rotation` 跟随 `attack_target` 转动。
- **`turret_rotation` 是炮塔瞄准角**：有独立炮塔的单位由 `body_rotation` 保持底盘朝向、由 `turret_rotation` 按转向速度转向 `attack_target` 并据此度量攻击夹角。
- **`motion_state` 跟随武器攻击目标而非机身锁定**：只要武器 `attack_target` 进入射程，即使 `mech_lock_target` 仍在射程外，单位亦可进入 `attacking` 停步开火；仅在 `moving` 状态下机身朝 `mech_lock_target` 移动。

---

### 复活等待（`rebirths.parquet`）

`rebirths.parquet` 为独立可选表（全场无复活等待任务时省略），逐帧记录 `DeadRebirthController.rebirthTasks` 中的全部活跃 `RebirthTask`，按 `(tick, unit_id)` 严格升序。同一帧内，`rebirths.parquet` 与 `units.parquet` 的 `unit_id` 集合严格互斥。

| 列名 | Parquet / Arrow 类型 | 可空 | 含义与约束 | 原生来源 |
| --- | --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号 | 逻辑帧计数器 |
| `unit_id` | `UINT64` | 否 | 复活中的单位 ID（沿用生前 `unit_id`） | `RebirthTask.mFightMech` |
| `team_id` | `UINT32` | 否 | 目标复活阵营（保留阵亡前被策反的目标阵营） | `(rebirthToTeam ?? mFightMech.currentTeamController).GetTeamIndex()` |
| `position` | `QVec3` | 否 | 预计复活落点（原地复活固定在阵亡点；跟随友军则随飞行员移动） | `RebirthTask.GetPosAndRotation` |
| `action` | `UINT8` (`RebirthAction`) | 否 | 复活阶段（原生 `None` 永不出现在快照边界） | `RebirthTask.moveState` |
| `elapsed` | `INT32` | 否 | 已流逝逻辑帧数，满足 `0 <= elapsed < duration`；跨阶段单调递增，进入 `rebirthing` 不重置 | `RebirthTask.taskTime` |
| `duration` | `INT32` | 否 | 任务总逻辑帧时长，满足 `duration > 0` | `RebirthTask.rebirthCostTime` |
| `follow_target` | `UINT64` | 是 | 跟随目标的 `unit_id`；`standing` 时恒为 `null`；`following` 时若同帧创建且无存活同类友军可为 `null`（1 帧）；`rebirthing` 尾段可继续保持非空 | `RebirthTask.followTarget` |

当 `follow_target = Some(t)` 时须满足 `t != unit_id`（不要求 `t` 仍位于同帧 `units.parquet`，因为 `t` 可能在同帧后续死亡连锁中阵亡）。复活完成后的下一帧，单位以原 `unit_id` 返回 `units.parquet` 且 `rebirth_count` 递增；若任务因失去可跟随友军或战斗结束而取消，则直接离开本表且不再回到 `units.parquet`。

---

### 投射物（`projectiles.parquet`）

每行对应 `ProjectileSystem.projectileControllers` 中的一个存活 `FightProjectile`（按 `(tick, projectile_id)` 升序）：

| 列名 | Parquet / Arrow 类型 | 可空 | 含义 | 原生来源 |
| --- | --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号 | 逻辑帧计数器 |
| `projectile_id` | `UINT64` | 否 | `ObjectKind::projectile` 稳定 ID | 释放观测序编号 |
| `team_id` | `UINT32` | 否 | 投射物所属阵营 | `controller.GetTeamController().GetTeamIndex()` |
| `owner` | `ObjectRef` | 是 | 发射者引用（哨兵导弹等无主投射物为 `null`） | `FightProjectile.GetOwner()` |
| `position` | `QVec3` | 否 | 世界坐标（Q32.32 米） | `FightTransform.GetPositionInt3D()` |
| `target` | `ObjectRef` | 是 | 当前目标引用 | `FightProjectile.GetTarget()` |
| `cached_target_position` | `QVec3` | 否 | 投射物缓存的目标坐标 | `GetTargetInfo().GetPosition()` |
| `cached_target_radius` | `INT64` | 否 | 投射物缓存的目标半径（Q32.32 米） | `GetTargetInfo().GetRadius()` |
| `move_range` | `INT64` | 否 | 生成时固化的射程上限（Q32.32 米） | `FightProjectile.moveRange` |
| `life` | `GaugeI32` | 否 | 当前与最大生命（可拦截投射物） | `GetLife()` / `GetMaxLife()` |
| `spawn_containing_shields` | `list<ObjectRef>` | 否 | 生成瞬间已包裹该投射物并免于碰撞的护盾列表（每项必为 `ObjectKind::shield`，按 `ObjectRef` 严格升序） | `ProjectileController.inEnergyShields` |

`owner` 与 `target` 可继续引用已离开当前快照的历史对象，其身份在整场录制中持续有效。存活投射物原生不旋转（`GetRotationInt() == 0`）且 `isReleased == false`，若构建违背则采集拒绝。

---

### 建筑（`buildings.parquet`）

每行对应一个存活 `BuildingState`。对双方分别合并 `FightTeam.GetTowers()`、`FightTeam.buildings`（含拦截器）与 `FightTeam.constructions` 并按对象指针去重，仅采集满足 `IsAlive()` 的成员，按 `(tick, building_id)` 升序存储。仅注册在 `BuildingSystem` 中的地图中立水晶（`teamType == -1`）不属于阵营建筑集合，不写入本表或 `identities.json.buildings`，其销毁亦不产生 `building_destroyed` 事件。

| 列名 | Parquet / Arrow 类型 | 可空 | 含义 | 原生来源 |
| --- | --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号 | 逻辑帧计数器 |
| `building_id` | `UINT64` | 否 | `ObjectKind::building` 稳定 ID | [身份编号与平局规则](#身份编号与平局规则) |
| `team_id` | `UINT32` | 否 | 所属阵营 | `FightTeam` 控制器索引 |
| `building_type_id` | `UINT32` | 否 | 原生建筑类型（`1=energy_tower`, `2=research_center`, `3=construction/interceptor`） | `FightCrystal.GetBuildingType()` |
| `position` | `QVec3` | 否 | 世界坐标（Q32.32 米） | `FightTransform.GetPositionInt3D()` |
| `bounds_width` | `INT64` | 否 | 包围盒宽（Q32.32 米） | `GetBoundsRect().size.x` |
| `bounds_height` | `INT64` | 否 | 包围盒高（Q32.32 米） | `GetBoundsRect().size.y` |
| `life` | `GaugeI32` | 否 | 当前与最大生命 | `GetLife()` / `GetMaxLife()` |
| `available` | `BOOLEAN` | 否 | 原生可用性标志 | `IsAvaliable()` |
| `targetable` | `BOOLEAN` | 否 | 当前是否为合法目标 | `IsValidTarget(visibility=0)` |
| `collision_enabled` | `BOOLEAN` | 否 | 建筑配置碰撞开关 | `GetBuildingData().get_EnableCollision()` |
| `skill` | `BuildingSkill` | 是 | 可索敌建筑（炮台）的主技能状态；双塔、城墙与拦截器恒为 `null` | `GetConstructionData().IsEnableSearchTarget()`, `GetMainSkill()` |

`BuildingSkill` 结构体包含：`lock_target: ObjectRef nullable`（`FightSkill.lockTarget`）与 `weapons: list<BuildingWeapon> required`（按 `weapon_index` 严格升序，每项 `{ weapon_index: INT32 required, rotation: INT64 required }`，其中 `rotation` 为 Q32.32 度）。

---

### 战场护盾（`shields.parquet`）

每行对应 `AdvancedEnergyShieldSystem.GetEnergyShields(fightGroup)` 全集中的一个 `FightEnergyShield`（按 `(tick, shield_id)` 升序）。本表仅覆盖战场球形护盾（不含单位自身 `personal_shield`）；失活但可重新激活或跨回合复原的护盾保留在本表中。

| 列名 | Parquet / Arrow 类型 | 可空 | 含义 | 原生来源 |
| --- | --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号 | 逻辑帧计数器 |
| `shield_id` | `UINT64` | 否 | `ObjectKind::shield` 稳定 ID | [身份编号与平局规则](#身份编号与平局规则) |
| `team_id` | `UINT32` | 否 | 原生只读所属阵营（策反携带者时不改变） | `GetTeamController().GetTeamIndex()` |
| `source_kind` | `UINT8` (`ShieldSourceKind`) | 否 | 护盾来源类型（未知运行时类采集拒绝） | `get_EnergyShieldData()` 运行时类型 |
| `owner` | `ObjectRef` | 是 | 绑定携带者，仅携带盾非空。临时生成盾的创建者记录在身份和创建事件中 | `GetOwner()` |
| `position` | `QVec3` | 否 | 球心世界坐标（Q32.32 米） | `FightTransform.GetPositionInt3D()` |
| `radius` | `INT64` | 否 | 拦截球半径（Q32.32 米） | `GetRadius()` |
| `energy` | `GaugeI32` | 否 | 当前能量与有效上限 | `GetEnergy()` / `GetMaxEnergy()` |
| `round_policy` | `UINT8` (`ShieldRoundPolicy`) | 否 | 回合结束策略 | `IsShortLifeTime()` / `IsResetNextRound()` |
| `active` | `BOOLEAN` | 否 | 当前是否参与拦截投射物 | `get_IsActive()` |
| `active_order` | `UINT32` | 是 | 在活跃集合中的 0-based 序号 | `GetActiveEnergyShields(fightGroup)` 索引 |
| `controller` | `ShieldControllerState` | 是 | 携带护盾控制器状态 | `AdvancedEnergyShieldController` |

`source_kind` 对应原生类型：`contraption`（`EnergyShieldContraption`）、`commander_skill`（`CS_EnergyShield`）、`owner_advanced`（`AdvancedEnergyShieldController`）、`spawned_temporary`（`SpawnAdvancedShieldController`）。`round_policy` 按原生分支优先级判定：`IsShortLifeTime()` 为真取 `destroy_at_round_end`；否则 `IsResetNextRound()` 为真取 `reset_to_max`；其余取 `retain_state`。

#### 携带护盾控制器（`controller`）与生命周期区别

```text
ShieldControllerState = {
  enabled          : BOOLEAN required,  // EnergyShieldBehaviour.IsEnable()
  energy_record    : INT32 required,    // AdvancedEnergyShieldController.energyRecord
  recover_due_tick : UINT32 nullable    // 1-based MCFR 逻辑帧 = native_recover_tick / 100
}
```

- **单位携带护盾（`owner_advanced`）**：
  - 能量耗尽、被 EMP 禁用或携带者阵亡时不从全集销毁，继续保留在 `shields.parquet` 并**维持同一 `shield_id`**（`active = false`、`active_order = null`），不触发 `shield_destroyed`。
  - 被 EMP 禁用时在 `controller` 中记录 `enabled = false` 与 `energy_record`（禁用前保存的剩余能量），解除禁用后恢复该保存能量。
  - `recover_due_tick` 严格镜像原生 `AdvancedEnergyShieldController.recoverTick`（按 `native_recover_tick / 100` 换算为 1-based MCFR 逻辑帧）：
    - 无自动恢复能力的携带护盾（`recoverInterval == 0`，如常规屏障科技或普通屏障装备）恒为 `null`；
    - 具备自动恢复冷却的携带护盾（`recoverInterval > 0`，如再生屏障）在开战前 `S(0)` 与尚未完成首次逻辑更新前（`recoverTick == 0`）为 `null`，首次更新起为 `Some(tick)`：护盾尚有能量（`energy.current > 0`）且启用时，每帧将 `recover_due_tick` 向前推进至 `current_tick + recover_ticks`；被 EMP 禁用期间冻结不推进；能量归零后保持目标帧号不变，直至达到 `current_tick >= recover_due_tick` 且携带者存活、未受科技禁用时，**复用同一 `shield_id`** 重置满能量重新激活并追加至所属活跃队列末尾。
- **独立部署 / 技能 / 临时生成护盾（`contraption`、`commander_skill`、`spawned_temporary`）**：
  - 能量耗尽或被移除时即离开全集并触发 `shield_destroyed`；后续再次生成的护盾视为全新实体，分配新的 `shield_id` 并触发 `shield_created`。

#### 活跃序号与策反归属

- 对于 `owner_advanced`，当携带者被策反切换阵营时，护盾在全集中的归属与只读 `team_id` **保持原阵营不变**，但其活跃列表跟随活体 `owner` 转移并追加至 `owner` 当前阵营活跃集合的末尾；其余三种来源护盾的活跃集合所属阵营恒为 `team_id`。
- 合法快照必须满足以下 5 条不变式：
  1. `controller.is_some() == (source_kind == owner_advanced)`；
  2. `active == active_order.is_some()`；
  3. 每个活跃阵营（`owner_advanced` 取活体 `owner` 当前 `team_id`，其余取 `shield.team_id`）内全部非空 `active_order` 严格连续覆盖 `0..k-1`；
  4. 活跃的 `owner_advanced` 护盾必须拥有同帧存活的 `owner`；
  5. `radius > 0`。

---

### 地形（`terrains.parquet`）

每行对应 `RangeItemSystem` 中某一 `RangeItemController.GetItems()` 内的动态地形（按 `(tick, terrain_id)` 升序）。尚未实例化或返回空集合的控制器视作无行。

| 列名 | Parquet / Arrow 类型 | 可空 | 含义 | 原生来源 |
| --- | --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号 | 逻辑帧计数器 |
| `terrain_id` | `UINT64` | 否 | `ObjectKind::terrain` 稳定 ID | [身份编号与平局规则](#身份编号与平局规则) |
| `team_id` | `UINT32` | 是 | 创建或归属阵营；无主地形为 `null` | `RangeItem.GetTeamController()` |
| `terrain_type` | `UINT8` (`TerrainType`) | 否 | 六种原生 `RangeItemType` 之一（与控制器交叉校验） | `RangeItem.GetRangeItemType()` |
| `position` | `QVec3` | 否 | 中心坐标（Q32.32 米） | `RangeItem.GetPosition()` |
| `radius` | `INT64` | 否 | 非负作用半径（Q32.32 米；允许为 `0`） | `RangeItem.GetRange()` |
| `grid` | `TerrainGridState` | 是 | 网格位图地形的原点、尺寸与逐行位掩码 | `IsGridMode()` / `GetGridBlock()` |
| `remaining_rounds` | `UINT32` | 是 | 跨回合剩余轮次（仅跨回合地形非空） | `GetDuration() - get_Round()` |
| `logic_lifetime` | `TerrainLogicLifetime` | 是 | 逻辑帧寿命 `{ elapsed: INT32, limit: INT32 }`（`elapsed >= 0, limit > 0`） | `RangeItem.time/lifeTime`（`FightGroundFire` 读自身同名字段） |
| `applications` | `list<TerrainApplicationState>` | 否 | 当前作用中的存活单位与周期时钟，按 `unit_id` 严格升序 | `affectedUnits` 与 `affectedUnitTimes` |

子结构约束：

- `TerrainGridState = { origin_x: INT64, origin_y: INT64, size_x: UINT32, size_y: UINT32, rows: list<UINT32> }`：`origin_x`/`origin_y` 为 Q32.32 米；`1 <= size_x <= 32` 且 `1 <= size_y <= 32`；`rows.len() == size_y`；每行仅低 `size_x` 位允许置 `1`。
- `TerrainApplicationState = { unit_id: UINT64 required, periodic_clock: struct<elapsed: INT32, duration: INT32> nullable }`：每条 `unit_id` 必引用同帧 `units.parquet` 中的存活单位；持续效果（如减速、减射程）无周期触发时 `periodic_clock` 为 `null`；周期效果要求 `elapsed >= 0 && duration > 0`，其时间单位为 `DurableContext.logic_step` 对应的**逻辑帧数**，而非 `time_units_per_second`。

---

### 编队经验（`formations.parquet`）

仅记录开局部署的原生 `MechTeam`（`1..=D`，含已全灭编队），按 `(tick, formation_id)` 严格升序：

| 列名 | Parquet / Arrow 类型 | 可空 | 含义 | 原生来源 |
| --- | --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号 | 逻辑帧计数器 |
| `formation_id` | `UINT64` | 否 | 原生 `MechTeam` 编队 ID（与 `identities.json.formations` 1:1 对应） | [身份编号与平局规则](#身份编号与平局规则) |
| `team_id` | `UINT32` | 否 | 所属原始阵营 | 编队原始阵营 |
| `experience` | `INT64` | 否 | 当前累计经验（Q32.32 原值；初始无经验且尚未获得任何经验时为 `-1.0` 即 `-2^32`） | `MechTeam.expFloat` |
| `max_experience` | `INT64` | 否 | 满槽经验上限（Q32.32 严格正值） | `MechTeam.maxExpFloat` |

战斗自然结束时，`BattleSystem.OnFightOver` 在末帧逻辑步内将经验截断为整数；强制超时则在末帧快照之后截断，因此强制超时的末帧快照可保留小数部分，整数化终值统一见 `Settlement`。

---

### 战损统计（`statistics.parquet`）

逐帧记录 `BattleStatisticManager` 当前回合累计统计，按 `(tick, team_id, recorder, recorder_id)` 严格升序：

| 列名 | Parquet / Arrow 类型 | 可空 | 含义与约束 |
| --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 逻辑帧号 |
| `team_id` | `UINT32` | 否 | 统计字典所属阵营（`< 2^8`）；独立统计单位记在其当前服务阵营下 |
| `recorder` | `UINT8` (`RecorderKind`) | 否 | `formation`（原生 `MechTeam`）、`construction`（`FightConstructionCombination` 或单体建筑）、`unit`（无 `MechTeam` 的单位：技能召唤、衍生单位及被策反单位） |
| `recorder_id` | `UINT64` | 否 | 正整数（`1 <= recorder_id < 2^48`）：`formation` 为 `formation_id`；`construction` 为该建筑组合内最小的 `building_id`（与 `identities.json.buildings[].recorder_id` 一致）；`unit` 为 `unit_id` |
| `damage` | `INT32` | 否 | 非负，`DamageMax`（全部减伤后、目标残血截断前的累计伤害） |
| `damage_real` | `INT32` | 否 | 非负，`DamageReal`（实际扣减的生命与个人护盾能量总和） |
| `kills` | `INT32` | 否 | 非负，`KillCount`（命中后目标不再存活的次数） |
| `damage_taken` | `INT32` | 否 | 非负，`DamageTaken`（承受的增伤后、减伤前伤害总和） |

原生规则下，双塔不设统计记录器（击中双塔仍计入攻击方输出）；无技能归属者的命中（火焰、酸液、战场技能打击、空投落地等）不计入 `statistics.parquet`，其完整统计由 `events.parquet` 因果归因字段提供。每场战斗开局全部部署编队与建筑组合即从 `0` 起建行，无 `MechTeam` 的单位在首次触发统计时建行。

---

## 迁移事件（`events.parquet`）

`events.parquet` 逐条记录逻辑帧推进期间的离散事件，全表按 `(tick, ordinal)` 严格升序。同一帧内 `ordinal` 从 `0` 起连续递增，且 `1 <= tick <= tick_count`。

### 公共列与载荷列

前 7 列为全部事件共享的头与引用列；Parquet 列名保持为 **`object`**（对应逻辑/JSON 结构 `Event.subject`）：

| 列名 | Parquet / Arrow 类型 | 可空 | 含义 |
| --- | --- | --- | --- |
| `tick` | `UINT32` | 否 | 事件所属逻辑帧 |
| `ordinal` | `UINT32` | 否 | 帧内 0-based 严格递增观测序 |
| `type` | `UINT8` (`EventKind`) | 否 | 事件类型标签（`0..=14`） |
| `object` | `ObjectRef` | 是 | 事件主体（JSON 字段名 `subject`） |
| `source` | `ObjectRef` | 是 | 直接因果来源 |
| `source_team_id` | `UINT32` | 是 | 来源或主体在事件边界时的阵营 |
| `target` | `ObjectRef` | 是 | 直接作用目标 |

随后 18 列为扁平化可空载荷列（每列均为 nullable）：

| 列名 | Parquet / Arrow 类型 | 适用事件 |
| --- | --- | --- |
| `skill_slot` | `UINT16` | `projectile_released`, `damage` |
| `weapon_index` | `INT32` | `projectile_released` |
| `position` | `QVec3` | `projectile_removed`, `unit_created`, `unit_died`, `building_destroyed`, `shield_created`, `shield_destroyed`, `terrain_created`, `terrain_removed`, `battle_skill_resolved` |
| `intercepted` | `BOOLEAN` | `projectile_removed` |
| `absorbed_by` | `ObjectRef` | `projectile_removed` |
| `amount` | `INT32` | `damage`, `healing` |
| `team_id` | `UINT32` | `unit_created`, `shield_created`, `terrain_created` |
| `unit_type_id` | `UINT32` | `unit_created` |
| `previous_team_id` | `UINT32` | `unit_team_changed` |
| `new_team_id` | `UINT32` | `unit_team_changed` |
| `source_kind` | `UINT8` (`ShieldSourceKind`) | `shield_created` |
| `reason` | `UINT8` | `unit_died` (`UnitDeathReason`), `building_destroyed` (`BuildingDestroyedReason`), `shield_destroyed` (`ShieldDestroyedReason`), `terrain_removed` (`TerrainRemovedReason`), `buff_removed` (`BuffRemovedReason`) |
| `terrain_type` | `UINT8` (`TerrainType`) | `terrain_created` |
| `radius` | `INT64` | `terrain_created`, `battle_skill_resolved` |
| `buff_id` | `UINT32` | `buff_applied`, `buff_removed` |
| `duration` | `INT32` | `buff_applied` |
| `sub_index` | `UINT32` | `battle_skill_resolved` |
| `interrupted_by` | `ObjectRef` | `battle_skill_resolved` |

每行**必须且仅允许**填充所属 `type` 定义的载荷列，其余所有载荷列必须为 `null`；读取器对任何多余非空列或缺失必填列一律拒绝。

### 15 种事件类型契约

| `type` | 必填引用与引用约束 | 载荷字段 | 语义 |
| --- | --- | --- | --- |
| `0` `projectile_released` | `object`（`projectile`）；`source` 为发射者（无主导弹为 `null`） | `skill_slot: u16\|null`, `weapon_index: i32\|null` | 投射物加入 `ProjectileSystem`；`skill_slot` 与 `weapon_index` 必须同非空或同为 `null` |
| `1` `projectile_removed` | `object`（`projectile`） | `position: QVec3`, `intercepted: bool`, `absorbed_by: ObjectRef\|null` | 投射物离开系统；`absorbed_by` 仅可引用 `ObjectKind::shield`，合法组合见[其余事件归因与边界细则](#其余事件归因与边界细则) |
| `2` `damage` | `target`；若由投射物携带则 `object` 为 `projectile`（否则 `null`）；`source` 为伤害来源（`unit`、`building`、`projectile`、`battle_skill` 或 `terrain`，细则见下节） | `amount: i32`, `skill_slot: u16\|null` | 一次正值实际伤害结果（`FightActor` 取 `damageReal`，护盾取实际扣能）；`skill_slot` 为出手技能槽位（投射物在发射时固化，主技能死亡后保留），非技能伤害（死亡/击杀爆炸、战场技能、空投落地、地形持续伤害）为 `null` |
| `3` `unit_created` | `object`（`unit`）；`source` 与 `source_team_id` 必填（来源见下节） | `position: QVec3`, `team_id: u32`, `unit_type_id: u32` | 战斗帧内新单位创建（不含开局部署，也不含 `isRebirth == true` 的复活重入） |
| `4` `unit_died` | `object`（`unit`） | `position: QVec3`, `reason: UnitDeathReason` | 单位死亡边界，携带显式死因与精确因果来源 |
| `5` `building_destroyed` | `object`（`building`） | `position: QVec3`, `reason: BuildingDestroyedReason` | 建筑摧毁边界，区分战斗摧毁与战终崩塌 |
| `6` `unit_team_changed` | `object`（`unit`）；`source = null`；`source_team_id = null`；`target = null` | `previous_team_id: u32`, `new_team_id: u32`（须 `previous_team_id != new_team_id`） | 战斗内策反或反策反切换阵营（触发范围见[其余事件归因与边界细则](#其余事件归因与边界细则)） |
| `7` `shield_created` | `object`（`shield`）；`source` 必填（来源见下节，开局已存在者不发事件） | `position: QVec3`, `team_id: u32`, `source_kind: ShieldSourceKind` | 护盾加入全集并获分配身份 |
| `8` `shield_destroyed` | `object`（`shield`）；`energy_depleted` 时填充致破 `source` / `source_team_id` | `position: QVec3`, `reason: ShieldDestroyedReason` | 护盾离开全集并结束生命周期 |
| `9` `terrain_created` | `object`（`terrain`）；`source` 按下节因果归因填充 | `position: QVec3`, `radius: i64`, `team_id: u32\|null`, `terrain_type: TerrainType` | 地形加入控制器集合并获分配身份 |
| `10` `terrain_removed` | `object`（`terrain`） | `position: QVec3`, `reason: TerrainRemovedReason` | 地形离开控制器集合并结束生命周期 |
| `11` `healing` | `target` | `amount: i32`（`> 0`） | 一次正值显示血条的治疗结果（`FightActor.AddLife` / `FightConstruction.AddLife` 前后生命差；排除 `isShowLifeBar == false` 的复活回满、侧翼传送恢复与 `ForceRecoveryLife`；无 `source`） |
| `12` `buff_applied` | `target`；`source` 按下节因果归因填充 | `buff_id: u32`, `duration: i32` | 增益新施加或刷新重置；`buff_id` 为 `BuffData.GetID()`，`duration` 为施加后剩余总帧数 |
| `13` `buff_removed` | `target` | `buff_id: u32`, `reason: BuffRemovedReason` | 增益从目标移除 |
| `14` `battle_skill_resolved` | `object`（必为 `ObjectKind::battle_skill`）；`source = null`；`source_team_id` 必填（释放阵营）；`target = null` | `interrupted_by: ObjectRef\|null`, `position: QVec3`, `radius: i64`（`>= 0`）, `sub_index: u32` | 战场技能第 `sub_index`（0-based）个子效果在 `position` 落地或被护盾截停结算；`radius` 为`GetSubEffectRange()` 的非负生效半径（Q32.32 米），单体召唤也保留该值，不能用随机散布范围替代；被战场护盾截停时 `interrupted_by` 必为 `ObjectKind::shield`，正常结算为 `null` |

### 四通道因果归因与显式死因规范

所有迁移事件共同构成闭合的因果链，跨 `producer = game` 与 `producer = simulator` 严格一致并全部进入内容哈希：

1. **战场技能直接打击、扩散打击、EMP 护盾打击与空投落地冲击**：
   - 凡由战场技能直接打击、扩散打击、EMP 护盾扣能或空投单位落地冲击（`rhino_assault`、`vulcans_descent`）引发的 `damage`、`unit_died`（`reason = combat`）、`building_destroyed`（`reason = combat`）与 `shield_destroyed`（`reason = energy_depleted`），其 `source` 一律记为 `battle_skill(skill_id)`，`source_team_id` 记为技能释放阵营。
   - 空投单位落地后的常规作战攻击与击杀记为 `source = unit(unit_id)`，通过 `identities.json.units[unit_id].origin` 关联回 `skill_id`。
2. **火焰与酸液地形持续伤害（含引燃油田与单位地形）**：
   - 地面火焰引发的 `damage` 与 `unit_died`（`reason = combat`）引用实际造成扣血的 `terrain(terrain_id)`。地块的创建来源由 `identities.json.terrains` 给出。
   - 酸液增益在初始化时绑定周期扣血的来源。地块施加时绑定 `terrain(terrain_id)`，战场技能被护盾截停并直接施加时绑定 `battle_skill(skill_id)`。例如第一个技能被护盾截停，尚无任何地块时，其 `buff_applied`、后续周期 `damage` 和由此致死的 `unit_died` 都引用 `battle_skill(1)`。禁止为此虚构地块或按扣血时的坐标寻找来源。
   - 同一酸液增益刷新时，`buff_applied.source` 指向本次施加者，`source_team_id` 保留增益的原生 `sourceTeamController`。刷新不重启周期时钟，后续周期伤害继续使用初始化时的来源与阵营，即使原地块已消失。增益移除时解除绑定，复用对象必须重新绑定。事件归因不改变快照的原生 `buffs[].source`。
   - 解体波重复施加时，`Buff.ReEnableDisposableEffect` 先于 `Buff.Reset`。本次即时扣血仍归属存续增益初始化时的来源与阵营，随后的 `buff_applied.source` 记录本次施加者。
   - 单位或建筑施加的 `buff_applied` 记 `source = unit` 或 `building`，战场技能施加的记 `source = battle_skill(skill_id)`，地形施加或刷新的记 `source = terrain(terrain_id)`（`units.parquet.buffs[].source` 语义见[增益列表](#增益列表buffs)）。
3. **实体创建、无主哨兵导弹与护盾击破因果**：
   - `unit_created` 必填 `source`（技能召唤为 `battle_skill(skill_id)`，产兵/自身死亡分裂/增益死亡召唤为 `unit(parent_unit_id)`，其中 `IBEC_DeadSummon` 取施加增益的 `buff.source` 单位）及 `source_team_id`；`shield_created` 必填 `source`（`battle_skill(skill_id)` 或 `unit(owner_unit_id)`）；`terrain_created` 的 `source` 记为 `battle_skill(skill_id)`、`unit(owner_unit_id)`，或相邻火焰地形连锁引燃油田（`ignite_oils`）时的直接触发火焰 `terrain(fire_terrain_id)`。
   - 无主哨兵导弹（`FightProjectile.GetOwner() == null`）造成的 `damage`、`unit_died`（`reason = combat`）、`building_destroyed`（`reason = combat`）与 `shield_destroyed`（`reason = energy_depleted`），其 `source` 记为 `projectile(projectile_id)`、`source_team_id` 记为发射阵营，并通过 `identities.json.missiles` 关联回部署装置 `contraption_index`。
   - `shield_destroyed` 在 `reason == energy_depleted` 时，从致破伤害上下文填充 `source` 与 `source_team_id`（覆盖 `unit`、`building`、`projectile`、`battle_skill`）。
4. **显式 `UnitDeathReason`（杜绝陈旧伤害源误归因）**：
   - **`combat`**：由致命伤害导致的死亡。`source` 与 `source_team_id` 取自死亡边界的活跃伤害上下文；若无活跃上下文，则回退至该单位最近一次正值已追踪伤害结果（包含被个人护盾吸收的命中，保持该伤害边界的阵营且不被后续阵营转换改写；不触发命中事件的生命扣除如电离额外扣血不覆盖该记录）。
   - **`suicide`**：由 `SuicideEffect` 自爆技能导致的死亡。`source = Some(unit(self_id))`，`source_team_id = Some(self_team)`，**绝不继承**此前历史 `last_damage_source`。
   - **`dominion_core`**：由统御核心（Dominion Core）崩解触发的友军全体销毁（含最后一名统御核心单位阵亡，以及最后一名统御核心单位被策反离队两种触发路径）。`source = Some(unit(trigger_dominion_uid))`（触发崩解的那名统御核心单位），`source_team_id = Some(collapsed_team_id)`，**绝不继承**此前历史 `last_damage_source`。
5. **显式 `BuildingDestroyedReason`**：
   - **`combat`**：生命被伤害打空而摧毁；`source` 与 `source_team_id` 填充自致毁伤害来源。
   - **`team_defeated`**：当一方再无存活单位、无复活中单位且无待入场召唤物时，`FightCoreSystem.TryDstroyTower` 在战终拆除该方剩余双塔与防御建筑（不含拦截器）；该事件按原生逻辑于拆除帧的下一逻辑帧（经 `DeadEffectSystem` 回调，仍在 `1..=terminal_tick` 内）写出，`source = null`、`source_team_id = null`。

#### 其余原因枚举触发条件

- **`ShieldDestroyedReason`**（在 `GroupAdvancedEnergyShieldManager.Destroy(FightEnergyShield)` 入口判定）：
  - `energy_depleted`：护盾能量已耗尽（仅伤害会在销毁前打空能量）；
  - `owner_destroyed`：能量未耗尽且护盾绑定有携带者（`owner != null`）；
  - `scripted`：其余非耗尽、无携带者的销毁入口；
  - `round_end`：回合结束移除发生在末帧快照之后，不写入事件流；
  - `unknown`：仅在原生销毁入口无法归入上述明确分支时使用。
- **`TerrainRemovedReason`**（在 `RangeItem.Remove()` 入口判定）：
  - `round_expired`：在 `RangeItemController.OnExitFight` 内移除（包括火焰，其控制器随战斗结束一并移除而不论轮次）；
  - `time_expired`：`IsTimeOver()` 为真；
  - `grid_depleted`：网格位图全部存活格均已清空；
  - `unknown`：油田被引燃转换为火焰，或被技能清除；`cleared` 不由原生入口写出。
- **`BuffRemovedReason`**（在 `BuffManager.RemoveBuff(Buff)` 回收至对象池前按调用入口判定）：
  - `expired`：`BuffManager.Update` 检测到持续时间耗尽；
  - `removed`：`RemoveBuff(IBuffData)` 按增益数据定向移除；
  - `team_changed`：`RemoveBuffEffect`（单位阵营转换清除增益）；
  - `technology_disabled`：`ClearSelfResourceBuffByDisableTech`（科技被禁用清除自源增益）；
  - `cleared`：`Clear`（承载对象退场清理，如单位阵亡）；
  - `unknown`：无法由上述入口确定的移除。

#### 其余事件归因与边界细则

- **`unit_team_changed` 触发边界**：仅在战斗内策反或反策反完成时（`TeamTranslationSystem.Update` → `TeamTranslationSystem.ChangeTeam`）写出，**排除**战终退场还原（`OnFightEnd`）、被策反单位阵亡还原（`OnMechDead`）与复活任务落位（`RebirthTask.RebirthMech`，其目标阵营已由 `rebirths.parquet.team_id` 与复活首帧 `units.parquet.team_id` 承载）。原生策反由累计 `control.sources` 触发而无单一施控者参数，故 `source` 与 `source_team_id` 恒为 `null`；若策反触发统御核心崩解，本事件按帧内 `ordinal` 严格排在随之产生的 `dominion_core` `unit_died` 之前。
- **`buff_applied.source_team_id`**：读取运行中增益的 `sourceTeamController`（含 `Buff.Reset` 后保留的原来源阵营，不被异阵营重复施加覆盖）。开战前已附加的增益不产出 `buff_applied`。
- **`projectile_released` / `projectile_removed` 的 `source_team_id`**：按采集边界最近一次存活快照解析发射者阵营（已阵亡发射者保留其最后观测阵营），独立于投射物自身的 `team_id`（发射后被策反的单位其滞空投射物仍按发射阵营造成伤害，但移除事件按发射者最后观测阵营记账）。
- **`projectile_removed` 三种合法组合**：原生拦截为 `intercepted = true, absorbed_by = null`；战场护盾吸收为 `intercepted = false, absorbed_by = Some(shield_ref)`；其余移除为 `intercepted = false, absorbed_by = null`。
- **同帧护盾与地形事件顺序**：同一采样边界内新加入的多个护盾/地形按其稳定 ID 顺序写出创建事件，随后按稳定 ID 顺序写出移除事件；同帧内生灭而无状态行的护盾与地形仍写出成对的创建与移除事件（`shield_created`/`shield_destroyed` 与 `terrain_created`/`terrain_removed`）。

---

## 战斗结算（`Settlement`）

`Settlement` 作为原生 JSON 对象存于 `meta.json` 的 `settlement` 字段中，采集自 `BattleSystem.OnFightOver` 经验截断与 `FightResultController.CalculateResult` 双方报告完成之后，独立于最后一帧战斗快照，既不修改末帧快照也不增加额外帧。无论自然结束或强制超时均须等待完整结算返回；缺失结果一律拒绝，禁止补零。

| 字段 | 类型与约束 | 含义 |
| --- | --- | --- |
| `formations` | `FormationState[]` | 全部原生 `MechTeam` 经 `MechTeam.PruneExp` 截断后的战后累计整数经验与满槽上限（含已全灭编队），按 `formation_id` 严格升序且无重复 |
| `teams` | `TeamSettlement[]` | 长度固定为 `2`，严格按 `team_id = 0, 1` 顺序排列 |
| `TeamSettlement.retained_contraptions` | `i32[]` | `FightReport.Contraptions` 中战后存留装置的部署索引，非负、严格升序、无重复 |
| `TeamSettlement.score` | 非负 `i32` | 战斗退出清理后的 `FightResultController.CalculateScore(team, true)` |
| `TeamSettlement.team_id` | `u32` | `0`（蓝方）或 `1`（红方） |

结算中每支编队的 `experience` 为经 `PruneExp` 截断后的战后累计整数化 Q32.32 经验（`experience % 2^32 == 0`，初始无经验且本场未获任何经验时保持原生哨兵 `-2^32`），`max_experience` 为正整数 Q32.32，且 `formations` 的 `(formation_id, team_id, max_experience)` 序列必须与终帧 `S(terminal_tick)` 的 `formations` 完全一致。自然结束等待投射物系统排空，强制超时则立即丢弃滞空投射物并直接结算。

### 与战斗结局（`FightOutcome`）的边界与投影契约

`mcfr::Settlement`（战斗结算）与 [`fight.md#结局段outcome`](../document/fight.md#结局段outcome) 定义的 `document::FightOutcome`（战斗结局）分属两个职责清晰的层次，不混为一谈：

- **`mcfr::Settlement`（底层原生结算，位于 `meta.json.settlement` 并入 `result_hash`）**：保持布局无关、严格镜像 `BattleSystem.OnFightOver` / `FightResultController.CalculateResult` 退出后状态，仅记录无法单凭 `S(terminal_tick)` 唯一得到的原生终值（强制超时截断后的经验、权威得分与 `FightReport.Contraptions`）。
- **`document::FightOutcome`（顶层文档结局，位于 `.mcfr` 之外且不入哈希）**：按布局阵营与索引（`blue`/`red`、`index`/`ordinal`）组织，承载面向 `fight`/`match`/`state`/`rpc` 的跨回合结转边（紧凑态）与全量战报（展开态）。

消费端（`mechcore convert --to fight`、`rpc simulate`）按以下四条确定性投影规则从 MCFR（`meta.json.settlement`、`layout.json`、`identities.json` 与首终帧 `S(0)`、`S(terminal_tick)`）无启发式构造紧凑 `FightOutcome`：

1. **核心扣血与得分**：`meta.json.settlement.teams[opp].score` 直接映射为对侧核心生命扣减 `Outcome.<side>.core_damage`（对应展开态 `Outcome.<opp>.score`）；
2. **编队累计经验**：`meta.json.settlement.formations[fid].experience` 经 `identities.json.formations[].placement_index` 1:1 关联至 `layout.json` 对应编队，直接换算为战后累计整数经验 `after = (raw == -2^32 ? 0 : raw / 2^32)`（须满足 `before <= after <= max_experience / 2^32`，其中 `before` 取自 `layout.json` 起始 `exp` 且须与入战初始帧 `S(0)` 一致），映射为 `Outcome.<side>.units[index].exp`（紧凑态省略 `after == before` 的未增长编队）；
3. **装置存留判定**：`meta.json.settlement.teams[t].retained_contraptions` 映射为 `Outcome.<side>.{shields(source=contraption), interceptors, missiles}` 的 `retained` 标志；
4. **战场技能滞留物结转**：终帧 `S(terminal_tick)` 的 `shields.parquet` 与 `terrains.parquet` 结合 `identities.json.{shields, skills, terrains}`，零启发式映射为 `Outcome.<side>.{shields(source=battle_skill), oils}`（空投护盾存留与本回合释放油田的 7 点 `12×12` 网格）。

---

## 物理存储与读写校验

### 物理编码与非规范写入提示

**规范性物理约束**（读取器严格校验）：

- ZIP 封装遵循[容器结构](#容器结构)的 STORE-only ZIP64 与固定成员顺序（九张可选逐帧表为空时省略），所有 ZIP 条目使用固定零值时间戳。
- 全部 Parquet 成员**不嵌入** `ARROW:schema` 元数据，亦**不携带**自定义 Parquet File Key/Value Metadata（读取器以本文档规定的规范 Arrow Schema 校验逐帧表；录制级元数据统一存于 `meta.json`）。
- 所有 Parquet 列块均须使用 **ZSTD** 压缩。
- 关闭 Page 级统计与 Page Offset Index；保留 **ColumnChunk 级 min/max 统计信息**以支持按 `tick` 裁剪 RowGroup。
- 逐帧表保持 **tick 优先**物理排序，按 `tick / 1024` 窗口（`0..=1023`、`1024..=2047` 等，每窗 `1,024` 帧且单行组不超过 `1,000,000` 行）刷写 RowGroup。
- 必需列表以空列表 `[]` 表示“当前无元素”，可空结构体表示 `Option<T>`；每张状态表逐帧完整存储当前集合，允许任意单帧独立重建 `S(t)` 而不回放前置帧。
- 基于外层 ZIP STORE 偏移，读取器可按字节范围直接懒加载任意成员的 Parquet Footer 与目标 RowGroup，无需全量解压或预先扫描全部成员字节。

**非规范写入提示（Writer Hints）**（不影响格式兼容性，读取器不锁定）：

- ZSTD 压缩等级推荐设为 **`6`**；读取器接受任意合法 ZSTD 压缩等级。
- 列编码策略属于非规范写入优化提示，读取器校验规范 Arrow Schema 与 ZSTD 压缩即可，不拒绝其他合法 Parquet 编码组合：
  - 全局字典默认关闭，对低基数列按列开启 `RLE_DICTIONARY`（包括枚举、阵营、类型 ID、固定半径、生命/能量上限，以及使用嵌套列路径寻址的子结构字段如 `life.maximum`、`mech_lock_target.kind` 等）；
  - 各表非递减 `tick` 列启用 `DELTA_BINARY_PACKED`；
  - `units.parquet` 与 `projectiles.parquet` 中的 Q32.32 `INT64` 坐标、速度与朝向列推荐使用 `BYTE_STREAM_SPLIT`（分离高 4 字节整数/符号位与低 4 字节小数位）配合 ZSTD 压缩。

### 写入生命周期与原子发布

写入器公开生命周期：

```text
create(producer, game_build, context, layout_json)
append_tick(S(0), E(0) = [])
append_tick(S(1), E(1))
...
append_tick(S(n), E(n))
finish(settlement, identities)
```

- 写入器在目标文件同目录创建临时成员与 `.zip.part` 文件；在 `finish()` 阶段写出 `meta.json`、`identities.json` 与全部 Parquet Footer 并完成 ZIP 封装后，使用 `McfrReader` 回读校验容器结构、元数据与哈希，最终通过 `persist_noclobber` 原子发布。目标路径创建时必须空闲，拒绝覆盖既有文件。
- 仅需要哈希时使用 `mechcore_frame::HashSink`，与归档写入器共享 `TrajectoryHasher`，无需创建归档。
- 每次写入前自动按[规范形式](#规范形式)整理 `WorldSnapshot` 并校验对象 ID、列表顺序与字段不变式；任意一次写失败即永久毒化写入器，仅完整成功的 `finish()` 会发布文件。

### 读取器校验清单

完整打开容器（`McfrReader::open()`）时，读取器必须校验以下全部项，任一项不通过即 fail-closed 拒绝：

1. **容器结构**：ZIP64 可读性、STORE 存储方式、成员名唯一性，以及成员集合与固定顺序严格符合[容器结构](#容器结构)（拒绝任何未声明成员）；
2. **录制元数据（`meta.json`，须在打开任何 Parquet 成员前完成）**：满足[规范 JSON 成员通用约定](#规范-json-成员通用约定)与[文件元数据](#文件元数据)的全部结构、字段类型、版本匹配、`durable_context` 与 `settlement` 约束；
3. **内嵌布局（`layout.json`）**：满足[规范 JSON 成员通用约定](#规范-json-成员通用约定)与[内嵌布局（`layout.json`）](#内嵌布局layoutjson)的全部校验约束；
4. **实体清单（`identities.json`）**：满足[规范 JSON 成员通用约定](#规范-json-成员通用约定)与[实体清单（`identities.json`）](#实体清单identitiesjson)的全部结构、排序及与 `layout.json`、`meta.json.settlement`、各逐帧表和事件的交叉一致性不变式；
5. **Parquet 物理层与 Schema**：`ticks.parquet`（行数等于 `meta.json.tick_count + 1`）及全部已存在逐帧表符合[物理编码与非规范写入提示](#物理编码与非规范写入提示)的规范性约束及各自表定义的 Arrow Schema 与可空性；
6. **时间轴与帧内排序**：`ticks.parquet` 帧号严格覆盖 `0..=terminal_tick`，`events.parquet` 帧号严格位于 `1..=terminal_tick`（禁止任何 `tick = 0` 事件），各状态表与事件表的物理与帧内顺序符合[规范形式](#规范形式)（含事件帧内 `ordinal` 从 `0` 连续递增）；
7. **行级与跨表语义不变式**：全部非零 ID 与合法枚举标签、`S(0)` 初始边界不变式（`E(0)` 为空、`projectiles` 与 `rebirths` 为空、开局部署单位精确覆盖 `1..=N` 且按 `(team_id, position.z, position.x)` 严格升序）、[复活等待](#复活等待rebirthsparquet)与[单位](#单位unitsparquet)互斥及字段约束、[战场护盾](#战场护盾shieldsparquet)全部不变式、[地形](#地形terrainsparquet)网格与存活作用列表约束，以及[迁移事件](#迁移事件eventsparquet)各类型的精确引用、载荷列集与边界约束；
8. **汇总哈希校验**：`ticks.parquet` 的 `tick_hash` 列连续且为 32 字节宽度，按[内容哈希](#内容哈希)由 `tick_hash` 列与规范序列化后的 `meta.json.settlement` 复算得到的摘要严格等于 `meta.json.result_hash`；
9. **结算一致性**：`meta.json.settlement` 满足[战斗结算（`Settlement`）](#战斗结算settlement)的全部结构、整值及与终帧 `S(terminal_tick)` 中 `formations` 的一致对应约束。

性能与按需校验边界：

- `McfrReader::published()` 校验 ZIP 目录后仅读取 `meta.json` 与 `ticks.parquet`（校验 `format`/`hash_profile` 并复算 `result_hash == BLAKE3(domain || tick_hashes || canonical(meta.json.settlement))`），无需打开任何状态表或事件表；
- `McfrReader::open()` 扫描全部状态及事件行以校验语义，汇总时使用已持久化的 `tick_hash` 列，无须逐帧重算；
- SQL 的 `McfrTables::open()` 校验目录和根成员，查询时检查所访问表及所需依赖。只读取部分表的查询不为未访问的表提供完整性保证；
- `first_divergence()` 直接比较已持久化的 `tick_hash` 序列；
- 读取单帧 `tick(t)` 时，读取器必须按[内容哈希](#内容哈希)重算该帧 `S(t)` 与 `E(t)` 的 `tick_hash` 并与持久化值比对，不匹配即拒绝。

---

## 规范形式

### 身份编号与平局规则

所有实体身份完全由战斗场景确定，独立于内存指针与采集来源：

- **单位（`unit_id`）**：
  - 生产者在进入战斗、首次逻辑更新前的 `S(0)` 按 `(team_id, position.z, position.x)`（Q32.32 原值）严格升序为部署单位分配 `unit_id = 1..=N`。同阵营部署坐标相等直接拒绝。读取器直接以 `S(0)` 校验开局部署成员恰好覆盖 `1..=N`、坐标严格有序以及原始阵营与编队首次出现顺序。
  - **第 1 帧即时生成的非部署单位**（如无延迟产兵线在首帧创建、且 `formation_id = null` 的单位）不存在于 `S(0)`，于 `T(1)` 随 `unit_created` 排在**全部开局已部署单位之后**连续编号，绝不与开局部署单位交错。
  - 战斗中新出现的单位按帧连续递增编号：同一帧首次编号且进入快照的单位按 `(team_id, position.z, position.x)` 排序，同键按 `unit_created` 的 `ordinal` 升序。随后接本帧已创建但尚未进入快照的延迟单位及同帧创建并阵亡而未入快照的单位，按创建事件发生顺序编号。历史引用在整个录制生命周期内保持首次分配的 `unit_id`。
- **编队（`formation_id`）**：
  - 仅对应开局已部署的原生 `MechTeam`，按上述开局已部署单位排序中首次出现的次序连续分配 `formation_id = 1..=D`。
  - 技能召唤、单位生产/分裂/复制及被策反单位**不分配**新的 `formation_id`（其 `units.parquet.formation_id` 为 `null`）。
- **建筑（`building_id`）**：
  - 开局建筑按 `(team_id, building_type_id, position.x, position.y, position.z)`（Q32.32 原值）严格升序分配 `building_id = 1..=B`；任意两座建筑排序键相等则失败拒绝（禁止使用原生指针或创建计数器破平局）。多节城墙的每一节按自身坐标独立取号；战斗中新增建筑按首次观测顺序追加。
- **战场护盾（`shield_id`）**：
  - 在 `S(0)` 一次性编号：按阵营分组（`0` 先于 `1`），每组内先活跃护盾按 `active_order` 升序，再该阵营非活跃护盾；所有初始护盾（装置盾、滞留空投盾、携带盾）均存在于 `S(0)` 且编号从 `1` 连续。
  - 非活跃组内的确定性排序键为 `(source_kind, owner, position.x, position.y, position.z, radius, round_policy, energy.maximum, energy.current)`；排序键不可区分时失败拒绝。
  - 在 `S(0)` 完成编号后，之后永不因失活、重新激活或 `active_order` 变化而重编号。后续战斗帧中新建护盾按首次观测顺序追加（同一采样边界内先快照中护盾按阵营及集合序，再同帧生灭无状态行的护盾按创建序）；离开全集的护盾指针永久墓碑化，其 `shield_id` 永不复用。
- **地形（`terrain_id`）**：
  - 开局已存在地形（`S(0)` 滞留油田）按 `(terrain_type, controller_item_index)` 升序编号；战斗中经 `RangeItemSystem.OnAddRangeItem` 新建的地形（含同帧生灭而无状态行的地形）按原生创建顺序连续递增追加编号。离开控制器集合的地形指针立即墓碑化，其 `terrain_id` 永不复用。
- **战场技能（`skill_id`）**：
  - 全部本回合战斗释放条目按 `(team_id, layout_ordinal)` 严格升序连续编号 `1..=K`（先蓝方 `team_id = 0` 按蓝方席位 `tactics` 数组下标序，再红方 `team_id = 1` 按红方席位 `tactics` 数组下标序）。
- **投射物（`projectile_id`）**：
  - 按 `projectile_released` 观测顺序从 `1` 连续递增编号。

**快照与集合内部规范顺序**：

| 集合 | 规范顺序 |
| --- | --- |
| `WorldSnapshot` 各状态集合 | `live_units` / `rebirths` 按 `unit_id`；`projectiles` 按 `projectile_id`；`buildings` 按 `building_id`；`shields` 按 `shield_id`；`terrains` 按 `terrain_id`；`formations` 按 `formation_id`；`statistics` 按 `(team_id, recorder, recorder_id)` |
| `TransitionEvents.events` | 按帧内观测序 `ordinal`（`0..m-1`） |
| `LiveUnitState` 内部列表 | `buffs` 与 `control.sources` 保持原生顺序；`skills` 按 `skill_slot` 升序；`weapons` 按 `weapon_index` 升序；`production_lines` 按 `source_id` 升序 |
| `ProjectileState.spawn_containing_shields` | 按 `ObjectRef`（`kind`, `id`）严格升序 |
| `BuildingSkill.weapons` | 按 `weapon_index` 严格升序 |
| `TerrainState.applications` | 按 `unit_id` 严格升序 |
| `Settlement` 集合 | `teams` 固定 `0, 1`；`retained_contraptions` 严格升序；`formations` 按 `formation_id` 严格升序 |
| `identities.json` 7 个数组 | `buildings` 按 `min(members)`；`formations` 按 `formation_id`；`missiles` 按 `projectile_id`；`shields` 按 `shield_id`；`skills` 按 `skill_id`；`terrains` 按 `terrain_id`；`units` 按 `unit_id` |

单帧关系：`E(t)` 为从 `S(t-1)` 推进至 `S(t)` 过程中观测到的离散事件，`S(t)` 为该帧逻辑推进完全结束后的帧末状态；对象在同一帧内发出死亡/摧毁事件并从 `S(t)` 消失属于正常边界行为。

### 内容哈希

全部哈希均采用 **BLAKE3**。每个摘要计算都以固定前缀开始，随后将域字符串及每个输入分段按定长前缀帧格式拼接喂入：

```text
prefix  = b"mechcore.mcfr.canonical\0"
segment = LE_u64(byte_length) || bytes
```

所有整型分段均采用指定宽度的**小端二进制补码原始字节**。公开文本摘要（如 `result_hash`）固定为 64 位小写十六进制字符；`ticks.parquet` 的 `tick_hash` 列存储原始 32 字节。

**哈希 Canonical JSON 编码规则**（适用于 `S(t)`、`E(t)` 与 `settlement`）：

- 紧凑 UTF-8 JSON（无多余空白）；
- 全部哈希类型的结构体字段均按字段名字节序声明并直接序列化，故除 `EventPayload` 外每个 JSON 对象的键均按 UTF-8 字节序严格递增；
- `EventPayload` 采用内部标签，其判别键 `"kind"` 恒排首位，其余载荷字段按字节序紧随其后；
- 仅下列 **4 项**在缺省/为空时从 JSON 对象中省略，其余全部字段（含可空字段的 `null` 值，如 `LiveUnitState.formation_id`、`RebirthState.follow_target`、`ShieldControllerState.recover_due_tick`、`BattleSkillResolved.interrupted_by`）均显式写出：
  1. `LiveUnitState.rebirth_count` 为 `0` 时省略；
  2. `LiveUnitState.siege_elapsed` 为 `null` 时省略；
  3. `LiveUnitState.production_lines` 为空列表 `[]` 时省略；
  4. `BuildingState.skill` 为 `null` 时省略。

哈希计算公式（`HASH_PROFILE = "30"`，域字符串将剖面编号 `n` 拼写为 `0.n.0`）：

```text
tick_hash(t) = H_content-tick-0.30.0(
    LE_u32(t),
    JSON(S(t)),
    JSON(E(t))
)   // 0 <= t <= n; E(0) 恒为空 {"events":[]}

result_hash = H_content-result-0.30.0(
    LE_u32(tick_count + 1),
    tick_hash(0),
    tick_hash(1),
    ...,
    tick_hash(n),
    JSON(settlement)
)
```

- **排除范围**：`meta.json` 中除 `settlement` 以外的全部录制级元数据（`format`、`hash_profile`、`producer`、`game_build`、`durable_context`、`result_hash`、`tick_count`、`terminal_tick`）、`layout.json`、`identities.json` 以及列编码/压缩等级等物理写入提示均**不参与**内容哈希（`result_hash` 中的 `JSON(settlement)` 仅对 `meta.json.settlement` 按上述哈希 Canonical JSON 规则序列化）。
- **格式与剖面解耦**：物理容器、索引元数据或非规范写入编码变更只递增 `MCFR_FORMAT` 而不移动 `HASH_PROFILE` 与钉住哈希；凡改变 `S(t)`、`E(t)`、`settlement` 的入哈希字节流定义则递增 `HASH_PROFILE`。禁止跨不同 `hash_profile` 比较内容哈希。
- **真值基准约束**：测试与回归夹具中的钉住哈希（pinned hashes）必须且只能来源于本机真实游戏录制，禁止使用模拟器输出回填基准哈希。

### 入哈希准入条件

内容哈希是衡量模拟器的裁判，`crates/mcfr/hashed-content.txt` 逐行锁死 `S(t)`、`E(t)` 与 `settlement` 的全部字段、枚举变体与取值，单元测试同时强制每一张参与哈希的逐帧表（除定位与标签列 `tick`、`ordinal`、`type`）的每一列均须出现在该清单中。

**即时分歧原则**：内容哈希直接读取战斗赖以演进的携带状态与因果事件，确保机制错误在其首次发生的逻辑帧即触发 `first_divergence()`，而非延迟至数帧后或结算阶段才暴露。

**单调增长原则**：内容哈希所覆盖的信息集合只能增长不能削弱；删减字段或放松语义会弱化全部既有比对。以下三类变更**不属于**移除：

1. **双射重编码**：旧表示与新表示可互相无损唯一推导；
2. **修正生产者误读**：修正此前偏离游戏原生语义的采集实现；
3. **省略未读写窗口内的沉睡值**：在游戏既不更新也不读取某对象状态的期间省略其值，并在其重新启用时完整记录（如被禁用技能或传送中单位的技能状态）。

**四项必要准入条件**（新字段须同时满足全部四项方可进入 `hashed-content.txt`）：

1. **属于战斗本身**：必须属于以下三类之一——
   - **结算输入（`settled`）**：直接决定核心伤害、战损统计、编队经验或得分；
   - **因果归因（`a cause`）**：指明时间轴已有变化（伤害、增益、创建、死亡、摧毁）的直接诱因；
   - **跨帧携带状态（`carried state`）**：由引擎跨帧保存并影响后续逻辑推进的计时器、计数器、进度值或状态机阶段。
   每帧临时重算的中间推理过程（如索敌候选评分、RVO 采样项）不属于战斗本身，应由外部研究工具保存于 MCFR 之外的旁路诊断探针目录。
2. **为游戏原生所有**：生产者须直读对应原生构建成员；可由同帧其余已记录字段直接推导的派生值不重复入表；但引擎在更早时刻固化保存的值（如投射物生成时固化的 `move_range`）允许准入。
3. **跨来源唯一一致**：原生回放录制、合成布局回放录制与模拟器对同一场战斗必须产出完全一致的值。
4. **单帧体积有界**：单帧数据量受限于 `O(实体数)`。

**滞后分歧即准入缺口**：若某机制偏移 1 帧或微调数值后仅在远晚于作用帧的时刻才首次分歧，说明承载该误差的状态尚未纳入哈希，应通过准入补齐该状态（外部诊断探针仅用于定位问题，不替代准入）。

**准入落地与影响范围**：修改 `crates/mcfr/hashed-content.txt` 的拉取请求必须逐行说明每条新增满足上述哪项条件、或每条移除属于三类非移除变更中的哪一类，并在真实游戏上重新录制所有受影响的钉住夹具。新增事件类型或枚举值仅移动实际触发它们的夹具哈希；新增普通字段或表会移动全部夹具哈希，除非采用缺省省略规则（如 `rebirth_count`、`siege_elapsed`、`production_lines`、`BuildingState.skill`），此时仅移动实际携带该字段的夹具哈希；在既有字段上出现新的配置表 ID（如新增益 ID）不属于结构准入。

---

## 排除字段

以下内容出于格式边界有意排除在对应表或哈希之外，而非遗漏：

| 排除内容 | 排除原因 |
| --- | --- |
| `E(0)` 与部署阶段预览状态 | `S(0)` 采样于进入战斗后（朝向重置、预索敌与入战初始化完成后、首次逻辑推进前），因此部署期受玩家交互顺序影响的预览朝向不进入录制；`E(0)` 恒为空且不写入 `events.parquet` |
| `meta.json` 中的 `match_seed` | 种子已唯一存储于 `layout.json.seed`，避免与 `meta.json.durable_context` 双份真值冲突 |
| `ticks.parquet` 中的自定义 Parquet File KV Metadata | 录制级元数据统一存于 `meta.json`，`ticks.parquet` 保持纯粹 2 列结构 |
| `.mcfr` 与 `Settlement` 中的 `FightOutcome`（战斗结局与展开战报） | 依赖布局索引并聚合终帧滞留物与战报统计，由消费端按[与战斗结局（`FightOutcome`）的边界与投影契约](#与战斗结局fightoutcome的边界与投影契约)确定性投影，不重复写入容器 |
| `units.parquet` 中的 `original_formation_id`、`member_index` 与 `lifecycle` | 不可变来源与部署槽位次序归属 `identities.json`，无需在每帧重复存储；复活态保留在独立可选表 `rebirths.parquet`，保持 `units.parquet` 全部存活战斗列非空 |
| 合成逻辑 `formation_id`（用于召唤/衍生/被策反单位） | `formation_id` 严格镜像原生 `FightMech.GetMechTeam()`，确保 `units`、`formations`、`Settlement`、`statistics` 与 `identities.json.formations` 语义 100% 一致 |
| 建筑的 `rotation` 字段 | 建筑在状态快照、Parquet Schema 与内容哈希中均不携带旋转角（可索敌炮台的武器旋转记于 `skill.weapons[].rotation`） |
| 地图中立水晶（`teamType == -1`） | 仅属于地图障碍与 RVO 环境，不属于双方阵营建筑集合，不写入 `buildings.parquet`、`identities.json.buildings` 或 `building_destroyed` |
| `BuildingDestroyedReason` 的碰撞压毁变体 | 全部已记录阵营建筑（双塔、防御建筑、拦截器）在引擎规则下均不可被碰撞压毁，仅存在 `combat` 与 `team_defeated` 两种合法死因 |
| `terrain_converted` 事件类型 | 油田被引燃转火在原生引擎中是移除油田并新建火焰地形，已由 `terrain_removed`、`terrain_created` 与 `identities.json.terrains[].origin = ignited_oil` 完整镜像 |
| 单位 `BuffManager` 的 `beHitDelayBuffInfos` 与 `ignoredBuffs` | `beHitDelayBuffInfos` 为受击 0–1 帧瞬态队列，次帧即在 `buff_applied` 与 `units.buffs` 显露；`ignoredBuffs` 为常驻装备/科技免疫清单，可由布局与 `units.buffs` 确定性推导，无独立计时器 |
| 建筑的 `BuffManager`（含 `towerBuffDatas`） | 拦截器无 `BuffManager`，双塔在标准对战中无可生效增益，防御建筑仅受失塔减益等少数增益且已由 `buff_applied` / `buff_removed` 完整见证 |
| 护盾的 `system_order` | 原生全集下标仅用于首帧编号与真机录制端内部一致性检查，`shield_id` 与 `active_order` 已完整表达所需顺序 |
| 参与内容哈希的 `layout.json`、`identities.json` 与 `meta.json` 非结算字段 | 上述内容属场景输入、静态元数据索引或容器头，不属战斗演化轨迹本身；一致性由读取器容器校验保证 |
| 单位累计移动距离（`GetTotalMoveDistanceWithoutDisableTech`） | 所有构成项（位置、运动状态、禁用科技增益与 RVO 求解周期）均已记录，仅由特定叠加增益读取并在增益层数变化时显露 |
| 属性修正明细（Corrections） | 增益、科技、军官与装备写入的修正明细可由 `buffs` 与布局推导，战斗实际读取的终值已记录于 `life`、`move_speed` 与技能 `attack_range`/`splash_range`/`attack_damage` |
| 派生战斗分析汇总 | 录制只存储引擎持有的状态与事件，不落盘随查询问题变化的派生报表（由 `mechcore query` 实时计算） |
| 外部诊断探针 | 探针记录单帧决策推理过程或视图动画姿态，不满足入哈希第一条件，独立存放于 MCFR 容器之外的旁路目录 |

---

## 待决问题

无。
