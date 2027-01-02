# 布局规范（Layout）

## 范围

布局（`kind: layout`）描述单场战斗开始时双方在棋盘上**对战斗可见的完整期望态**，是[状态](state.md#到布局的投影)向战斗模拟输入的确定性投影（`layout = project(state)`）。它只声明棋盘最终所处的状态，不包含构造该状态的决策历史，也不携带 `reactor_core`、`supply`、`unlocked_units`、`shop`、`next_index` 或 `random_state` 等经济与跨回合字段。

布局独立于决策过程和执行后端。

- **确定性模拟器**：由 `mechcore-document` 校验并编译战斗输入；单位数值按[单位配置契约](../modpack/unit.md)解析，而非写入布局本身。模拟器对支持范围外的能力按名拒绝（边界详见[表达边界与未覆盖范围](#表达边界与未覆盖范围)）。

与本格式族其余文档的分工：

- [`pack.md`](../modpack/pack.md)：定义运行时加载的规则包（`ModPack`）、规则目录树（`rules/`）与兼容构建匹配；
- [`state.md`](state.md)：定义完整回合态（含资源态与战斗态）以及 `project(state) -> layout` 投影映射；
- [`match.md`](match.md)：定义整场对局多段 YAML 流与 `kind: match` 头文件；
- [`action.md`](action.md)：定义模式注册动作的文档表示与序列规范化；
- [`fight.md`](fight.md)：在 `layout` 之上叠加战斗结果与内容哈希钉住（pin）契约。

读取与校验遵循严格拒绝（fail-closed）原则：未知字段、缺失或非 `layout` 的 `kind`、未录入当前加载 `ModPack`（`rules/`）的实体名称、以及与当前规则包 `compat_build` 不匹配的 `game_build` 在严格校验路径一律报错拒绝（历史构建迁移见 [`migrate.md`](../mechcore/migrate.md)）。

### 表达边界与未覆盖范围

1. **终态投影**：布局只表达战前部署终态。科技与军官在部署前就绪，侧翼传送等行为按战斗规则初始化。动作历史不参与战斗演算。相同规则、布局与种子产生相同的战斗结果。
2. **赛制与地图范围边界**：`layout` 与 `fight` 面向物理地图（`rules/maps/<map>.yaml`）独立执行，无须加载任何模式（`modes/`）即可编译与模拟；当前标准执行器绑定双席位南北对向的 1v1 物理地图，多席位或其他朝向组合在执行绑定处显式 fail-closed 拒绝。战场技能覆盖 `rules/entities/tactics/<slug>.yaml` 中的位置指向型战斗技能。
3. **模拟器模块化闭合边界**：模拟器按[战斗架构](../simulation/architecture.md)显式声明其支持的战斗模块与机制闭包；对于处于该闭包之外的机制、地图障碍或实体组合，模拟器在开战前严格按名拒绝（fail-closed）而不做近似。具体支持范围以模拟器模块注册及拒绝结果为准。

---

## 文档结构与根级字段

布局文档顶层包含且仅包含以下字段：

| 字段 | 要求 | 说明 |
| --- | --- | --- |
| `kind` | 必填常量 | 固定写作 `layout`。仅作为文档根节点判别符（子树不得重复）；读取器最先解析该字段，缺失或指向其他类型时直接拒绝。 |
| `game_build` | 可选字符串 | 文档所依据的规则包兼容构建版本。缺省时默认取当前加载 `ModPack` 的 `compat_build`（见 [`pack.md`](../modpack/pack.md#内容指纹与版本匹配)）；写入规范形式时若与当前包一致则省略；严格读取仅接受与当前加载包一致的构建标识，不匹配或空字符串严格拒绝（历史版本通过 [`mechcore migrate`](../mechcore/migrate.md) 迁移）。 |
| `map` | 可选字符串 | 规则包 `rules/maps/<slug>.yaml` 定义的物理地图 slug，禁止为空字符串；缺省时由 `MapRegistry` 按物理地图规则解析默认物理地图（标准规则包为 `training_base`），不依赖是否加载模式。 |
| `seed` | 可选 `i32` | 战斗默认随机种子，禁止为 `0`。 |
| `round` | 必填整数 | 回合号，须 `>= 1`，用于参与战斗随机流派生与回合上下文记录。 |
| `sides` | 必填映射 | 物理地图席位名到阵营战斗数据的映射。固定建筑由地图绑定到席位 |

完整规范 YAML 示例：

```yaml
kind: layout
map: training_base
seed: 12345
round: 3
sides:
  north:
    team: red
    perks:
      research_center: [fortification]
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -100}}
  south:
    team: blue
    perks:
      energy_tower: [fortification_ii]
      global: [attack_enhancement, enhanced_range, high_mobility]
      marksman: [extended_range, quick_reload, range_enhancement]
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -50}, exp: 12/650, equipments: [laser_sights]}
    - {name: arclight, index: 1, position: {x: -310, y: 20}, travelling: true, source: joined}
    constructions:
    - {name: defensive_wall, index: 0, position: {x: 140, y: -105}}
    contraptions:
    - {name: interceptor, index: 0, position: {x: 5, y: -95}}
    - {name: shield, index: 3, position: {x: 100, y: -150}}
    tactics:
    - {name: shield_airdrop, standing: {position: {x: -285, y: -22}}}
    - {name: mobile_beacon, positions: [{x: -100, y: -150}, {x: 0, y: -100}, {x: 100, y: -50}]}
```

席位按键字典序输出。空集合及默认值省略。

### 种子与地图

- **`map`**：选择当前 `ModPack` 的 `rules/maps/` 中定义的物理地图 slug；缺省时使用物理默认地图，空字符串或未知 slug 直接拒绝。所选地图决定了席位区域、具名固定建筑实例与中立晶体障碍（纯物理地图无需模式即可独立编译与模拟）。`state` / `match` 中的场景 `map_id` 在投影层映射到对应物理 `map` 与场景席位 `[blue_slot, red_slot]`。
- **`seed`**：可选有符号 32 位整数（`i32`）。**明确拒绝 `0`**——`0` 通常代表请求系统随机生成种子，若允许写入文档则同一文件将不再对应唯一确定场景；缺省 `seed` 本身即表达“由执行器生成非零种子”。
- **`seed` 的调用点覆盖优先级**：`seed` 本质上是战斗参数而非状态属性，布局只为其提供默认值，实际执行时由调用点决定最终取值：
  - `convert --to mcfr` 按「命令行 `--seed` → `layout.seed` → 生成非零随机种子」顺序解析（`--seed 0` 同样拒绝，自动生成也不得取 `0`）；
  - MCFR 录制文件内嵌的 `layout.json` 必须写入最终解析得到的非零 `seed` 与解析后的显式物理 `map`、`game_build`，缺失任一者一律拒绝。

### 回合与侧翼规则

`round`（`>= 1`）对应游戏 `Match.get_RoundCount()`，标志着本布局所属的回合节点并参与战斗随机流派生。Schema 本身对 `round` **不设上限**。

侧翼规则严格在 **Mode 层**与 **Layout 层**分离：

- **Layout 层（单场战斗输入）**：战斗严格按每支编队的 `travelling` 标记执行，**不读取模式历史、不限制侧翼开放回合**——仅强制空间不变式（`travelling: true` 只能出现在侧翼区域，主部署区编队禁止标记 `travelling: true`；任意回合包括第 1 回合均允许按物理地图侧翼区域与显式 `travelling` 标记独立构造战斗）。
- **模式层**负责侧翼开放回合、移动权限与跨区历史。独立布局不推断获取路径。

---

## 坐标系与部署空间规则

布局使用自包含的二维 `(x, y)` 部署平面坐标系（布局中的 `y` 为平面南北纵轴，**不是**三维仿真世界坐标的垂直高度轴）。每个坐标均表示在**所属阵营局部坐标系**下的位置：

- 战场中心为 `(0, 0)`；
- `+y` 始终从己方指向对手方向；
- `+x` 始终指向己方右侧；
- 己方主部署半区恒为负 `y` 区间。

Schema 中所有坐标对均写作单个 `{x, y}` 映射（`x`、`y` 为精确有符号 `i32` 整数；拒绝 `10.0` 等小数形式）。

### 阵营变换与世界坐标映射

编译器在向原生或模拟内核提交前，按以下规则将阵营局部坐标映射至棋盘基准坐标（即蓝方坐标系）：

```text
blue: native(x, y) = local( x,  y)
red:  native(x, y) = local(-x, -y)
```

进入模拟器内核或 MCFR 录制后，该二维平面映射到左手 Y 轴朝上的三维世界水平轴：`layout.x -> world.x`、`layout.y -> world.z`（世界 `y` 为垂直高度）。这一变换独立应用于所有单位、建筑、装置的 `position`、`recordPosition`，所有战场技能释放坐标 `positions`，所有滞留护盾 `position` 与滞留油田 `control_points`；对于红方的滞留油田 `grid_rows`，编译与导入边界同步将其行列方向各做 180° 翻转。**180° 阵营变换不会改变单位自身的 `rotated` 布尔值。**

### 部署矩形区域

在所属阵营局部坐标系下，地图（全图边界为 `x ∈ [-360, 360], y ∈ [-310, 310]`，尺寸 `720 × 620`）划分出三个互不重叠的部署矩形：

| 部署区域 | 局部 `x` 范围 | 局部 `y` 范围 | 适用对象与规则 |
| --- | --- | --- | --- |
| 己方主部署区 | `[-300, 300]` | `[-310, -10]` | 所有建筑、拦截器，以及中心 `y < 10` 的普通单位（导弹装置中心同样限此区域） |
| 左侧翼（左埋伏区） | `[-360, -300]` | `[10, 310]` | 容纳中心 `y >= 10, x < 0` 的普通单位 |
| 右侧翼（右埋伏区） | `[300, 360]` | `[10, 310]` | 容纳中心 `y >= 10, x >= 0` 的普通单位 |

左、右两侧翼在游戏内属于各自独立的 `MapRegion`（彼此间或主区与侧翼之间跨越均属于跨区移动）。除滞留物和导弹/护盾适用专用边界外，所有部署实体的**完整足迹矩形**必须全部落入所属区域边界以内（允许边缘精确相切，中心在界内但足迹探出界外时拒绝）。

### 区域感知旋转、碰撞空间与网格对齐

1. **区域感知旋转与有效世界足迹**
   单位的 `rotated` 标志相对于**所在区域**定义，而非绝对世界朝向：主部署区内 `rotated: true` 交换宽与高；而左右侧翼自身相对主区已有原生 90° 朝向。因此，基础足迹 `width × height` 在有效部署平面上发生宽高转置的条件是且仅是：**`rotated` 与“是否位于侧翼”二者相异（异或关系）**。例如：基础足迹 `50 × 20` 的爬虫，在主区 `rotated: false` 与侧翼 `rotated: true` 下有效占位均为 `50 × 20`；在主区 `rotated: true` 与侧翼 `rotated: false` 下有效占位均为 `20 × 50`。
2. **共享碰撞空间**
   蓝红双方各自的所有**单位、建筑与拦截器（`interceptor`）**在同一平面内共享同一碰撞空间（红方先做 180° 旋转变换再检查）：任意两个实体的有效足迹矩形不得出现正面积重叠（边缘精确相贴合法）。双方各两座固定基础设施塔各占 `20 × 20` 固定空间（位于世界坐标 `(±140, ±170)`），任何与四塔重叠的放置一律按区域限制（`RegionLimit`）拒绝。`shield` 与 `missile` 不参与此部署碰撞检查。
3. **`10 × 10` 网格对齐同余规则**
   所有单位、建筑与拦截器足迹的四个顶点必须全部落在 `10 × 10` 部署网格交点上。等价地，对每个坐标轴独立检验中心同余条件：
   - 当该轴有效尺寸 `size ≡ 0 (mod 20)` 时，要求 `center ≡ 0 (mod 10)`；
   - 当该轴有效尺寸 `size ≡ 10 (mod 20)` 时，要求 `center ≡ 5 (mod 10)`。
   常见示例（主部署区）：`20 × 20` 须 `x ≡ 0, y ≡ 0`；`30 × 30` 须 `x ≡ 5, y ≡ 5`；未旋转 `50 × 20` 须 `x ≡ 5, y ≡ 0`；旋转后 `20 × 50` 须 `x ≡ 0, y ≡ 5`（以上模均指 `mod 10`）。侧翼先按规则 (1) 转置有效宽高，再应用同一同余条件（例如侧翼中 `rotated: true` 的 `50 × 20` 爬虫同样要求 `x ≡ 5, y ≡ 0 (mod 10)`）。
4. **护盾与导弹的独立区域规则**
   `shield` 与 `missile` 不使用足迹和 `mod 10` 对齐规则：
   - `missile` 中心须位于己方主部署区 `x ∈ [-300, 300], y ∈ [-310, -10]`；
   - `shield` 半径为 70 米，其圆形范围允许边缘与己方主部署区边界相切，因此整数中心坐标须满足 `x ∈ [-230, 230], y ∈ [-240, -80]`。

### 实体足迹表

所有 33 种标准单位、3 种建筑与拦截器的基础足迹尺寸如下（未录入目录的类型严格拒绝，不从机甲碰撞半径反推）：

| 基础足迹（`width × height`） | 涵盖实体 |
| --- | --- |
| `20 × 20` | 单位：`arclight`、`marksman`、`vortex`；建筑：`anti_armor_turret`、`rapid_fire_turret` |
| `30 × 30` | 单位：`centurion`、`farseer`、`hacker`、`rhino`、`sabertooth`、`scorpion`、`tarantula`、`wraith`；装置：`interceptor` |
| `40 × 20` | 单位：`hound`、`phoenix`、`typhoon`、`void_eye` |
| `40 × 40` | 单位：`fortress`、`melting_point`、`raiden`、`sandworm`、`vulcan` |
| `50 × 20` | 单位：`crawler`、`fang`、`fire_badger`、`mustang`、`phantom_ray`、`sledgehammer`、`steel_ball`、`stormcaller`、`wasp` |
| `50 × 50` | 单位：`overlord` |
| `60 × 10` | 建筑：`defensive_wall` |
| `70 × 70` | 单位：`abyss`、`mountain`、`war_factory` |

---

## 席位与阵营持有关系（`sides`）

`sides` 以所选物理地图 `slots` 的席位 slug 为键；每个席位独立持有 `team`（`blue` / `red`，决定敌我关系）、`perks`、`units`、`constructions`、`contraptions` 与 `tactics`。当前标准 1v1 执行器要求 `sides` 恰好包含一个 `team: blue` 席位（朝向 `north`）与一个 `team: red` 席位（朝向 `south`），且键名均属于所选物理地图的已声明席位；非法席位名、缺失或重复阵营、以及多席位组合均在编译与执行绑定处 fail-closed 拒绝。

每个席位的 `team` 与 `units` 为必填（可执行战斗布局每侧至少包含 1 支有效编队）；其余所有可选字段在缺省时均取下表基准值：

| 层级 | 字段 | 缺省默认值 |
| --- | --- | --- |
| 席位级 | `perks` | `{}` |
| 席位级 | `units`、`constructions`、`contraptions`、`tactics` | `[]` |
| 编队级 | `index` | **无默认值（必填）** |
| 编队级 | `level` / `exp` / `rotated` / `travelling` | `1` / `0` / `false` / `false` |
| 编队级 | `equipments` / `source` | `[]` / `legacy` |
| 编队级 | `recordPosition` / `recordRotated` | 分别缺省等于该编队当前 `position` / `rotated` |

### 命名约定与封闭词表

布局统一使用蛇形英文名替代数字 ID（写数字 ID 直接拒绝；所有名称经当前加载 [`ModPack`](../modpack/pack.md) 的 `rules/` 目录树解析）：

- **单位词表**：来自当前规则包 `rules/entities/units/` 中定义的全部可部署标准单位；
- **建筑词表**：来自当前规则包 `rules/entities/structures/` 中的 `fortification` 建筑（如 `defensive_wall`、`anti_armor_turret`、`rapid_fire_turret`）；
- **装置词表**：来自当前规则包 `rules/entities/contraptions/` 中的装置（如 `shield`、`interceptor`、`missile`）；

### Perk 与固定建筑

席位 `perks` 按 `global` 和实体类型分组。`units[].equipments` 按穿戴顺序引用独立装备定义。校验穿戴能力及静态过滤，不依赖模式库存或额度。

固定建筑按地图 `structure_order` 注册，位置和实例 ID 由物理地图提供。`perks.energy_tower: [fortification_ii]` 作用于本席位全部能量塔。声明 `singleton: true` 的建筑每席位至多一座。未强化时使用建筑基础属性。

按[Perk 作用域](../modpack/perks.md)解析每次持有，禁止未知身份、无战斗效果的条目和不兼容的绑定。编译后 `effects` 非空即保留，包括显式 `deferred`。同名跨域项独立，重复次数不得丢失。布局不保存模式价格、获取渠道或替换历史。

### 编队来源（`source`）

```yaml
units:
- {name: marksman, index: 3, position: {x: 0, y: -50}}
- {name: sabertooth, index: 8, position: {x: -105, y: -155}, source: delivered}
- {name: rhino, index: 9, position: {x: 40, y: -60}, source: joined}
```

每支编队的 `source` 说明其在本回合的入场身份，战斗在开局一刻对三者加以区分：

| `source` 取值 | 含义 |
| --- | --- |
| `legacy` | 前序回合遗留至今的旧编队（默认值，规范形式省略）。人工布局可在任意回合建模 `legacy` 编队。 |
| `delivered` | 本回合开启时交付的小队。 |
| `joined` | 本回合新加入的编队（须显式写出）。 |

来源、索引区间与战斗规则约束：

- **索引单调分段不变式**：原生分配器按创建时间顺次发号，因此全局编队索引必严格分属三个连续递进区间：**所有 `legacy` 索引 `<` 所有 `delivered` 索引 `<` 所有 `joined` 索引**。任何破坏区间顺序的声明一律拒绝。
- **战斗索敌差异（`IsOldUnit`）**：开战瞬间拥有武器且不阻挡的防御建筑选择初始朝向时，只从对方塔、炮台与 `IsOldUnit` 为真的目标（即 `legacy` 编队与 `delivered` 小队，**绝不含 `joined` 编队**）中按目标权重与角度距离评分择优转向，且 `delivered` 小队按位于棋盘原点 `(0, 0)` 参与评分与测角。
- **非战斗回放上下文剥离**：已被战地回收的 `delivered` 编队索引在开战时不在棋盘上、不影响战斗演算，因此不在纯布局文档中保留 `recovered` 字段。

### 编队（`units`）

`units` 列表列出本阵营在战前依然存活在棋盘上的所有编队，每项包含：

- **`name`**：33 种单位蛇形英文名之一。
- **`index`**：必填非负整数，为单位获分配的终身唯一身份编号（一经出售或摧毁永不复用，允许存在空洞缺号）；在 `units` 中须随声明顺序严格单调递增。
- **`position`**：所属阵营局部坐标系中的精确整数中心 `{x, y}`。
- **`source`**：`legacy`（默认省略）、`delivered` 或 `joined`。
- **`recordPosition` / `recordRotated`**：仅限 `source: legacy` 编队声明的可选回合开局位姿，分别缺省等于当前 `position` 与 `rotated`（规范形式在相等时省略）；`delivered` 与 `joined` 禁止携带。两者共同构成该遗留编队的战前准备期成员坐标，须整体满足部署区域与 `10 × 10` 网格对齐校验，但不作为当前占位参与部署碰撞检查；开战时防御炮台按此准备位姿对其评分定角，正式交战则使用当前 `position` 与 `rotated`。从对局起止状态投影时，若遗留编队未移动/未转向则省略。
- **`level`**：可选等级，范围 `1..=max_level`（标准 1v1 单位为 `1..=9`），缺省为 `1`。
- **`exp`**：当前等级内经验槽位进度，写作 `"<current>/<maximum>"` 字符串（如 `12/650`）。`current` 为非负整数，`maximum` 须严格匹配当前 `ModPack` 的 `rules/entities/units/` 中该单位该等级（`1..=max_level`）对应的满槽上限（满经验条件为 `current >= maximum`，规范形式在 `current == 0` 时省略整个 `exp` 字段）。
- **`rotated`**：可选布尔值，缺省 `false`，含义见上文[区域感知旋转](#区域感知旋转碰撞空间与网格对齐)。
- **`equipments`**：该编队穿戴的装备蛇形英文名列表（缺省 `[]`），**严格按装配先后顺序排列（不可重排）**。布局层校验实体穿戴限制（不可佩戴装备的单位 `wears_equipment: false` 或不满足装备 `filter` 一律拒绝）；每支编队的装备槽位额度（基础 1 槽 + `equipment_expansion` 等经济军官扩展）归 Mode 层校验，纯布局不因过滤纯经济专家而拒绝多装备编队。
- **`travelling`**：可选布尔值，缺省 `false`。仅允许位于侧翼的单位声明 `true`（主区单位写 `true` 非法）。

### 建筑（`constructions`）

`constructions` 描述棋盘上静止的建筑（缺省 `[]`），每条须含 `name`、`index` 与 `position`。`index` 由 `ConstructionManager` 按释放顺序分配，生命周期内恒定且永不复用（已出售或摧毁的建筑留下永久空号；测试模式快照里的 `10000` 偏移量会在读取时自动剥离），须为非负整数且在列表内**严格单调递增**。建筑与装置使用彼此独立的索引分配器，因此同号在两边可独立存在。

注意一段长墙（`defensive_wall`）在 MCFR 中可能对应多行建筑实体（由 `index` 与 `FightConstruction.GetConstructionChildIndex` 联合区分）；布局中的 `index` 是阵营内全局稳定的部署对象编号，而非 MCFR 里的单行 `building_id`。

### 装置（`contraptions`）

`contraptions` 描述部署终态时棋盘上依然存在的所有装置（含早先回合保留的以及下回合已重置能量待恢复的护盾；不含已触发移除的导弹与已摧毁的拦截器；缺省 `[]`），每条包含 `name`、`index` 与 `position`（三类装置均不带额外位置字段）。

`index` 由 `ContraptionManager` 独立分配器按释放顺序赋予，永不复用、允许缺号、须非负且在列表中严格递增。规范采集时会校验护盾半径与最大能量是否匹配选定原生配置，并对拦截器/导弹投影的平面整数坐标严格拒绝对小数做四舍五入。

### 战场战术（`tactics`）

`tactics` 同时描述两类与战场技能相关的棋盘状态：早先回合释放遗留至今的**滞留条目（`standing`）**，以及**本回合释放的战斗条目（`positions`）**。每条元素必居其一（同时出现或同时缺失均拒绝）。标准 1v1 仅覆盖当前规则包 `rules/entities/tactics/<slug>.yaml` 中以位置为目标且能影响战斗的技能；需要指定单位/建筑作为目标的辅助技能（如 `field_recovery`、`redeployment`、`intensive_training`）已即时改写对应属性，不进入布局 `tactics`。

#### 滞留条目

```yaml
tactics:
  - name: shield_airdrop
    standing: {position: {x: -285, y: -22}}
  - name: sticky_oil_bomb
    standing:
      control_points:
        - {x: -24, y: 11}
        - {x: 80, y: 1}
      grid_rows:
        0: [240, 1020, 2046, 2046, 4095, 4095, 1023, 511, 254, 126, 60, 48]
        1: [240, 1020, 1022, 510, 255, 127, 63, 63, 30, 30, 12, 0]
        5: [16, 28, 30, 30, 63, 63, 127, 127, 254, 510, 1020, 240]
        6: [48, 124, 126, 254, 255, 511, 1023, 2047, 2046, 2046, 1020, 240]
```

滞留条目对应跨回合存活的场地对象，不记录来源槽位，在开战前直接重建而非作为本回合释放，既不占用技能库存也不占用释放顺序。仅护盾类（`effect.category == "shield"`）与跨回合线式油污类（`deployment.shape.type == "line"`、`effect.category == "terrain"`、`effect.kind == "oil"` 且 `effect.rounds == 2`）战场技能允许携带 `standing`（支持同一规则包中多个护盾或油污技能并存并各自保留真实 `name` 独立校验与恢复；标准 1v1 中对应 `shield_airdrop` 与 `sticky_oil_bomb`；其他任何技能出现 `standing` 即按名拒绝）：

- **滞留护盾（如 `shield_airdrop`）**：写作 `standing: {position: {x, y}}`。空投护盾在被击破前可跨多回合持续存在（回合间自动恢复满能量），同一阵营可同时持有多个（每座盾一条）。它通过技能途径而非装置途径创建，没有装置 `index`，只需中心落在全图范围 `x ∈ [-360, 360], y ∈ [-310, 310]` 内即可（圆盘可探出部署半区）。同一回合新释放的护盾技能记为释放条目而非滞留条目。
- **滞留油田（如 `sticky_oil_bomb`）**：写作 `standing: {control_points: [p0, p1], grid_rows}`，按原始释放次序每发一条（跨回合油田限定 `deployment.shape.type == "line"`、`effect.category == "terrain"`、`effect.kind == "oil"` 且 `effect.rounds == 2`，其他地形或 `effect.rounds == 1` 绝不会跨回合遗留）：
  - `control_points`：恰好两个阵营局部整数点 `[起点, 终点]`，两者确定直线路径；须满足该源技能 `deployment.shape.length` 的固定长度截断规则（如 `sticky_oil_bomb` 为 105 米），且经该技能半径外扩后必须与全图 `[-360, 360] × [-310, 310]` 有交叠（含边缘相切）。原生 `FixedMath` 的线式散射函数据此精确展开出下标 `0..count` 共 `count` 个定点油斑圆心（如 `sticky_oil_bomb` 为 `0..=6` 共 7 个；由于步长与定点数开方精度原因，中间与末点均会落在带小数的 Q32.32 定点值上，无法以整数位置表达，必须由控制点重算恢复）。
  - `grid_rows`：可选映射，键为存活圆点下标 `0..count`。若省略或为空映射 `{}`，表示全部 `count` 个完整圆形均完整存活；若非空，则其键集合即为**存活圆点全集**（缺席键代表该油斑已被提前清除或完全消除）：映射值若为空列表 `[]` 表示该圆完整未受裁切，否则必须匹配由源技能半径按 5 米格推导出的 `N × N` 圆格位掩码尺寸（如 30 米半径对应恰好 12 个 `0..=4095` 无符号整数，至少 1 个活跃格，禁止越界高位），构成被护盾裁切后的占格位掩码——第 `i` 项对应局部 `+x` 方向的列 `i`，低 `N` 位对应局部 `+y` 方向的行格（红方整体按局部系翻转 180°）。
  - 由于跨回合油田总寿命限定为 2 回合，跨回合进入下一战时必然仅剩 1 回合且单场战斗过程本身不消耗剩余回合数，因此滞留条目不设剩余回合字段（执行器与模拟器重建时固定按 `elapsed_rounds = 1`、剩余 1 回合恢复）；存活圆点集合已由 `grid_rows` 的键集唯一表达，也不再另设独立存活下标列表。

执行器在部署阶段安装完装置之后、开始任何本回合释放之前，按规范形式顺序先重建所有 `shield_airdrop`、再重建所有 `sticky_oil_bomb`，从而确保源文档与规范形式打出完全一致的战斗。

#### 本回合释放条目

本回合释放条目的数据结构为 `{name, positions}`，其中 `positions` 为精确 `i32` 局部坐标列表（即使单点技能也必须写作单元素数组 `[{x, y}]`，不使用 `position_1` 等拆分键；且战场技能位置不适用单位足迹或 `mod 10` 网格规则）：

- **位置元组长度与定长截断规则**：单点技能取 1 个目标中心；两点线式技能取 `[起点, 终点]`（第二点为实际坐标而非方向向量），且两点距离须落在当前规则包 `deployment.shape.length`（如 `incendiary_bomb` / `acid_blast` 140 米、`smoke_bomb` 160 米、`sticky_oil_bomb` 105 米、`ion_blast` 180 米）经向零整数截断（`MapVector`）后的可达像元范围内；`mobile_beacon`（含 `mobile_beacon_card`）取 3 个有序点：`[选中/起始点, 中间路径点, 终点]`。各技能所需静态与运行时 `GetEffectPositionCount()` 须严格一致（禁止截断或补齐）。
- **Mobile Beacon 200 米截断规则**：每对相邻点之间必须能被客户端 200 米放置圆盘后的向零整数截断（`MapVector`）所覆盖——校验时检测对应整型截断像元矩形是否与 200 米圆盘相交（允许对角方向相切像元，但排除精确轴向延拓出的整米外切像元）。
- **重复释放与语义不可交换性**：同技能可在一回合中合法释放多次（如导弹专家提供两枚导弹轰炸），故 `tactics` 中本回合释放段落代表严格有序的最终有效释放而非集合。**规范化器绝不可对本回合释放条目重排序**：同一阵营的散射类战场技能按释放顺序依次从该阵营唯一共享的 `FightTeam.random` 流中抽取散布坐标（蓝红两流相互独立，且均在每回合 `BattleSystem.OnEnterDeployment` 时重置）。相比之下，`units` 声明顺序不消耗共享随机流，因而允许按 `index` 规范重排。
- **地图与敌塔几何校验**：编译器依据全图 `720 × 620` 边界（见上文[部署矩形区域](#部署矩形区域)）与敌方双塔固定局部中心 `(-140, 170)`、`(140, 170)` 在变更前做静态几何预检，并与战斗内核的技能释放边界校验保持一致。

---

## 规范形式

同一个游戏初始战斗状态在规范形式下仅对应唯一一份文档。规范形式要求：**省略所有与公有默认值等价的语法**，并按以下规则重排各集合：

| 字段 / 集合 | 规范顺序与省略条件 |
| --- | --- |
| 根级与席位字段序 | 根级 `kind`、`game_build`、`map`、`seed`、`round`、`sides`。席位 `team`、`perks`、`units`、`constructions`、`contraptions`、`tactics` |
| `units`、`constructions`、`contraptions` | 按 `index` 升序 |
| `perks` | 分组、名称按字典序，保留重复项。装备保持穿戴顺序 |
| `tactics` | **所有滞留条目排在最前**，先按 `name` 升序（`shield_airdrop` 先于 `sticky_oil_bomb`），同类内部护盾按 `(x, y)` 升序、油田按 `control_points` 升序；**其后接本回合释放条目且严格保持原有释放顺序（绝不重排）** |
| 默认值省略 | `game_build` 等于当前加载 `ModPack` 的 `compat_build`、空列表/空映射、单位 `level: 1`、`exp` 的 `current == 0`、`rotated: false`、`travelling: false`、`source: legacy`、`recordPosition == position`、`recordRotated == rotated`，以及全 7 点完整无裁切的油田 `grid_rows` 均省略 |

在文本排版层面，规范布局文档严格共用 [`match.md#规范形式`](match.md#规范形式) 所规定的**三条统一 YAML 拼写规则**（序列元素单行 flow 化、全标量键值单行 flow 化、其余保留块式），从而使每一支编队、建筑、装置、坐标对与技能条目占据单行。反序列化读取器同时兼容等价的块式写法。[MCFR 规范](../mcfr/mcfr.md) 中的 `layout.json` 使用相同的紧凑语义与集合顺序，显式写出解析后的物理 `map`、`game_build` 和非零 `seed`，按规范 JSON 编码。对同一份已规范布局再次执行规范化不会产生任何字节变动。

### 展开形态（`mechcore format --expanded` 与 `convert --to layout --expanded`）

- 与 [`state.md#展开态战场技能与-sub_effects-字段`](state.md#展开态战场技能与-sub_effects-字段) 及 [`rpc.md#rules请求`](../mechcore/rpc.md#rules请求) 的边界一致，展开形态的布局文档仅在消费 `GrRandom::team_stream(round, team)` 的两类随机圆打击技能 `tactics` 条目上额外展开只读衍生字段 `sub_effects`（紧凑态严格省略）：
  - `orbital_bombardment`（15 项）与 `lightning_storm`（30 项）直接在条目上附带 `sub_effects: [{tick, position: {x, y}, radius}, ...]`（按释放宣言顺序消费 `GrRandom::team_stream(round, team)`）；
  - 其余 12 类静态打击/Buff/地形技能、所有 `standing` 滞留条目（含 `sticky_oil_bomb` 与 `shield_airdrop`）、5 种空投召唤、`mobile_beacon` 与 `shield_airdrop` 释放均禁止携带 `sub_effects`。
- 读入时按 [State](state.md) 重算并核对 `sub_effects`，通过后剥离。固定建筑坐标与静态足迹由地图及规则目录提供。

---

## 排除字段

以下字段出于设计边界有意排除在本规范之外：

| 排除字段 / 概念 | 排除原因 |
| --- | --- |
| `mode_state`、席位级 `structures`、实例级 `perks`、`structure_levels`、`modifiers`、`techs`、`variants`、`recovered` | 布局只保存阵营强化、穿戴装备及存活棋盘 |
| `map_id` | 布局绑定物理地图 slug（`map`）；模式场景变体 `map_id` 归属 `state`/`match`。 |
| `reactor_core`、`supply` 与商店额度 | 属于经济与跨回合决胜资源（归属 `state`），与单场战斗棋盘无关；合成回放仅在内部按需填充临时 `supply`。 |
| 独立于 `tactics` 的滞留物列表 | 游戏将滞留护盾与油田保存在面板技能槽的 `rangeItems` 内，归入 `tactics[].standing` 更忠实于真实结构。 |
| 油田等地形材质名称 | 材质类型唯一取决于留下它的 `tactics[].name`。 |
| `standing` 中的 `active_sub_effects` 与 `remaining_rounds` | 存活油斑圆点已由 `grid_rows` 键集唯一表达；标准 1v1 油田跨回合仅可能剩 1 回合且单场战斗不依赖剩余回合数（对比 MCFR `terrains.remaining_rounds` 仅记录当时余寿）。 |
| `opening_techs`、`reinforcement_techs` 与候选下标 | 布局表达结果状态而非获取路径，且候选卡片下标为瞬态值不具备静态稳定性。 |
| 外部回放快照随机流状态 | 战斗仅消耗由 `seed` 和 `round` 派生的战斗随机流与单队随机流（见 [随机流与确定性](../mode/mode.md#随机流与确定性)）。 |
| 玩家外观与账号信息 | 皮肤、玩家个体种子、账号 ID 与展示名均不影响战斗模拟判定。 |
| 外部回放操作时间戳 | 动作仅按排列顺序生效，战斗模拟不读取操作时钟。 |

---

## 待决问题

无。
