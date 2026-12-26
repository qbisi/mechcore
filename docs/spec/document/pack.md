# 规则包规范（ModPack）

## 范围

规则包（`ModPack`）是 `mechcore` 引擎在运行时加载的完整数据单元，封装一场对局与战斗仿真所需的全部静态规则配置（单位、科技、装备、军官、指挥官技能、建筑、装置、地图、能量塔、蓝图、经济与增援表）、可选跨版本迁移清单，以及可选前端视觉与本地化资产清单（`assets/`）。

引入 `ModPack` 的核心边界：

- **引擎与游戏数据解耦**：核心引擎 crate（`mechcore-document`、`mechcore-simulation`、`mechcore-mcfr`、`mechcore-engine`）不内嵌任何具体游戏的数据或版本号，也不读取仓库级版本文件；一切规则数据通过运行时加载的 `ModPack` 注入。
- **确定性与可复现性**：相同的基础包与规则叠层序列编译出完全一致的 `CompiledCatalog` 与 `blake3` 内容指纹（`fingerprint`），支撑回放校验、跨端联机与多包并存对比。
- **规则与表现分离（统一载体、独立校验）**：
  - `mechcore-document` 同时负责 `data/`、`compat/` 与 `assets/`（清单结构校验、源包路径重定基与 RFC 7396 叠层合并）的静态解析；
  - `mechcore-simulation` 与 `mechcore-mcfr` 只读取编译后的规则目录，完全忽略 `assets/`；`assets/` 的任何变更均**不影响** `fingerprint`；
  - 既支持自创完整包将 `data/` 与 `assets/` 一体化打包，也支持在纯规则基础包之上叠加**纯资产叠层包（Asset-only Overlay）**。
- **声明式行为扩展（`behaviors_v1`）**：规则包可在 `capabilities` 中声明 `"behaviors_v1"` 并通过 `behaviors` 字段指向声明式状态机目录（按文件名排序合并目录下全部 `*.json`）或单文件 JSON；状态机定义参与 `fingerprint` 计算，并在包编译阶段绑定 `data/technologies.json` 参数。

与本格式族其余文档的分工：

- [`layout.md`](layout.md)、[`state.md`](state.md)、[`match.md`](match.md)、[`fight.md`](fight.md)、[`action.md`](action.md)：定义消费 `ModPack` 实体名称与规则的对局/战斗文档格式；
- [`unit-rules.md`](../simulation/unit-rules.md)：定义 `data/units.json` 中单单位静态战斗字段的详细语义；
- [`timeline.md`](../engine/timeline.md)：定义前端回放时间轴如何以语义键关联本规范中的 `assets/` 视觉与本地化清单；
- [`migrate.md`](../mechcore/migrate.md)：定义 `compat/aliases.json` 与 `compat/retired.json` 驱动的历史文档迁移规则。

---

## 目录布局与分发形态

一个完整的 `ModPack` 支持三种等价载体：

1. **目录形态**（开发、本地加载与版本控制默认形态）；
2. **单文件归档形态（`.mpack`）**（发布、CLI 安装与浏览器拖放导入形态，标准 ZIP 归档）；
3. **单 JSON 形态**（`BuildCatalog` 合并文本，或含清单、数据与可选资产清单载荷的内存包，用于 WebAssembly、测试与 RPC 传输）。

目录形态约定如下：

```text
<pack_dir>/
├── pack.json               # 必填：规则包清单（Manifest）
├── data/                   # 完整包必填；叠层包可选（纯资产叠层包可省略）
│   ├── meta.json           # constants、bindings、tower、opening、advance_teams、blueprints、energy_tower_skills、constructions、extra_constructions、contraptions、extra_reactor_scores
│   ├── units.json          # units
│   ├── technologies.json   # technologies
│   ├── maps.json           # maps
│   ├── commander_skills.json
│   ├── equipments.json
│   ├── officers.json       # officers、supply_reinforcement_officers
│   └── reinforcements.json # unit_reinforcements、reinforcements
├── compat/                 # 可选：跨版本迁移与退役卡清单
│   ├── aliases.json
│   └── retired.json
├── behaviors/              # 可选：声明式状态机目录（也可为单文件，需声明 behaviors_v1 能力）
│   └── *.json
└── assets/                 # 可选：前端视觉与本地化资产（仿真内核与指纹忽略）
    ├── manifest.json       # 视觉/动作/VFX/图集语义绑定清单
    ├── i18n/               # 多语言展示名称与效果说明
    │   ├── en.json
    │   └── zh.json
    ├── models/             # 可选：3D 模型或网格资源
    └── icons/              # 可选：单位立绘、科技与技能图标
```

当包仅通过单一合并 JSON 提供数据时，可在 `pack.json` 中使用 `data_file` 指向该单文件，替代 `data_dir` 的 8 分片布局；`data_dir` 与 `data_file` 互斥，完整包未显式声明时默认读取 `data/` 目录。

### 单文件归档形态（`.mpack`）

`.mpack` 是标准 ZIP 归档，内部路径布局与目录形态完全一致（归档根目录直接包含 `pack.json`、`data/` 或 `data_file`，以及可选的 `compat/` 与 `assets/`，禁止在顶层额外包裹一层目录）。

加载与解压 `.mpack` 须遵循以下 fail-closed 安全与确定性约束：

- **路径安全**：归档内全部条目须使用正斜杠相对路径，禁止绝对路径、反斜杠、`..` 父目录穿越、NUL 字节、重复规范路径与符号链接（symlink）；
- **资源上限**：强制限制最大条目数（`4096`）、单份 JSON 条目解压体积（`32 MiB`）与整包解压总字节数（`128 MiB`），按实际读取解压字节数计数而非轻信 ZIP 头字段；
- **确定性打包**：由 `mechcore pack bundle` 生成的 `.mpack` 按文件路径字典序写入、固定 DOS 时间戳（`1980-01-01 00:00:00`），且打包前强制通过完整清单、规则编译（完整包）及可选 `assets/` 校验。

---

## 本地包库（Pack Store）与静态源索引

为简化跨仓分发后的本地管理，CLI 与桌面宿主共享统一的本地包库（Pack Store），核心仿真库本身保持 100% 离线零网络依赖：

### 目录布局与路径优先级

本地包库根目录按以下顺序解析：

1. 环境变量 `MECHCORE_PACK_HOME`（若设置且非空）；
2. `$XDG_DATA_HOME/mechcore/packs`（若设置且非空）；
3. 用户主目录下的 `~/.local/share/mechcore/packs`（Windows 为 `%LOCALAPPDATA%\mechcore\packs`）。

目录结构如下：

```text
<pack_home>/
├── packs/<id>/<version>/          # 已安装完整包（目录形态 + .mechcore-install.json 元数据）
├── overlays/<id>/<version>/       # 已安装叠层包（目录形态 + .mechcore-install.json 元数据）
├── profiles/<name>.json           # 声明式组合配置（1 个基础包 + 0..N 个有序叠层）
├── active-profile                 # 可选默认激活的命名 profile 名称（由 `pack profile use` 维护）
├── sources.json                   # 已登记远程源清单（默认空数组，零内置商业源）
└── cache/sources/<name>.json      # 显式刷新缓存的静态源索引快照
```

### 声明式 Profile 与逻辑引用解析规则

命令行 `--profile <target>`、环境变量 `MECHCORE_PROFILE` 与 `<pack_home>/active-profile` 按顺序生效（`--profile` > `MECHCORE_PROFILE` > `active-profile`），统一承载「1 个基础包 + 0..N 个有序叠层」的配置栈。Profile JSON 文件格式如下：

```json
{
  "schema_version": 1,
  "base": "my-pack@1.0.0",
  "overlays": ["hd-assets@1.0.0"]
}
```

`<target>` 按以下规则无歧义解析：

- 若 `<target>` 为 `.json` 文件路径，则读取为声明式 Profile JSON（文件内显式相对路径相对该 `.json` 所在目录解析，逻辑引用从 Pack Store 解析）；
- 否则若 `<target>` 含路径分隔符（`/` 或 `\`）、以 `.` 开头、以 `.mpack` 结尾或本地文件系统已存在对应文件/目录，则作为单包路径直接加载（等价于 `{base: <target>, overlays: []}`）；
- 否则先在 `<pack_home>/profiles/<target>.json` 中查找同名声明式 Profile；若不存在，再按 `<id>` 或 `<id>@<version>` 在 `<pack_home>/packs/` 中查找已安装基础包（省略 `@<version>` 时按分段版本号选取最新已安装版本）；
- 未命中时严格 fail-closed 报错（退出码 `2`），**绝不隐式联网下载，也绝不回退扫描当前工作目录**。

### 静态源配置与索引格式

远程包源是一份托管在静态 HTTPS（测试允许 `file://`）上的 `index.json`，无需中心化后端服务：

- **源配置 `sources.json`**：`{"schema_version": 1, "sources": [{"name": "<name>", "url": "<url>"}]}`，也支持通过环境变量 `MECHCORE_PACK_SOURCES="name=url,..."` 注入临时只读源；
- **静态索引 `index.json`**：顶层包含 `schema_version`（`1`）、可选 `generated_at` 与 `packs` 数组；每条记录声明 `id`、`version`、`kind`（默认 `"pack"`）、可选 `compat_build` / `extends`、`capabilities`、`url`、`sha256`（64 位小写十六进制）、可选 `fingerprint`（完整包为 64 位小写十六进制 `blake3` 摘要）与可选 `size_bytes`；
- **双重校验与多源消歧**：从源安装 `.mpack` 时强制校验下载字节的 `sha256` 与解压编译后的规则 `fingerprint`（若索引声明）；多个源同时提供同一 `<id>[@<version>]` 且未指定 `--source <name>` 时 fail-closed 拒绝。

---

## 完整字段形态

### 清单文件 `pack.json`

`pack.json` 采用严格校验（`deny_unknown_fields`），未知字段一律拒绝：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 必填 | 清单与数据目录 Schema 版本，当前固定为 `1`；不支持的版本直接拒绝。 |
| `kind` | 字符串 | 可选 | 取值 `"pack"`（默认，完整基础包）或 `"overlay"`（叠层修改包，可修改规则数据、资产清单或两者）。 |
| `id` | 字符串 | 必填 | 规则包规范标识，仅允许小写字母、数字、`-` 与 `_`（如 `reference`、`standard_1v1`、`balance_v2`）。 |
| `version` | 字符串 | 必填 | 非空版本标识字符串（如 `1.0.0`）。 |
| `name` | 映射 | 可选 | 多语言展示名（`en` / `zh` 键值映射）。 |
| `description` | 字符串 | 可选 | 规则包简述。 |
| `compat_build` | 字符串 | 可选 | 与对局/回放文档 `game_build` 字段对齐的兼容构建标识；省略时回退为 `version`。 |
| `extends` | 字符串 | 可选 | 仅用于 `kind: "overlay"`：声明目标基础包 `id`（加载器校验与实际基础包 `id` 一致；省略表示可叠加于任意基础包）。 |
| `data_dir` | 字符串 | 可选 | 相对包根目录的数据分片目录路径，完整包默认 `"data"`；不得包含 `..` 或绝对路径。与 `data_file` 互斥。 |
| `data_file` | 字符串 | 可选 | 相对包根目录的单文件完整目录 JSON 路径；不得包含 `..` 或绝对路径。与 `data_dir` 互斥。 |
| `compat_dir` | 字符串 | 可选 | 相对包根目录的兼容清单目录路径（若存在则读取其中可选的 `aliases.json` 与 `retired.json`）。 |
| `assets_manifest` | 字符串 | 可选 | 相对包根目录的前端视觉与本地化清单路径（惯例为 `"assets/manifest.json"`）；不得包含 `..` 或绝对路径。仿真内核与规则指纹忽略该路径内容。 |
| `capabilities` | 字符串数组 | 可选 | 声明本包依赖的引擎能力集（默认 `["builtin_v1"]`；支持 `"behaviors_v1"`）。出现当前引擎不支持的能力名时在加载阶段严格拒绝（fail-closed）。 |
| `behaviors` | 字符串 | 可选 | 相对包根目录的声明式状态机目录（合并其下全部 `*.json`）或单文件路径；声明非空 `behaviors` 时须在 `capabilities` 中包含 `"behaviors_v1"`，否则加载器显式拒绝。 |

完整基础包 `pack.json` 示例：

```json
{
  "schema_version": 1,
  "kind": "pack",
  "id": "reference",
  "version": "1.0.0",
  "name": { "en": "Reference Pack", "zh": "参考规则包" },
  "data_dir": "data",
  "assets_manifest": "assets/manifest.json",
  "capabilities": ["builtin_v1"]
}
```

规则叠层包 `pack.json` 示例：

```json
{
  "schema_version": 1,
  "kind": "overlay",
  "id": "reference-fast-sniper",
  "version": "1.0.0",
  "extends": "reference",
  "data_dir": "data"
}
```

纯资产叠层包 `pack.json` 示例（不声明 `data_dir` / `data_file`，只覆盖视觉与本地化资产，规则指纹保持不变）：

```json
{
  "schema_version": 1,
  "kind": "overlay",
  "id": "reference-hd-skin",
  "version": "1.0.0",
  "extends": "reference",
  "assets_manifest": "assets/manifest.json"
}
```

### 数据分片与兼容清单

- **基础包（`kind: "pack"`）**：在 `data_dir` 模式下必须完整提供全部 8 个标准分片（`meta.json`、`units.json`、`technologies.json`、`maps.json`、`commander_skills.json`、`equipments.json`、`officers.json`、`reinforcements.json`），各分片顶层键不得重复，且 `meta.json` 的 `schema_version` 须等于 `1`、`build` 须与清单 `compat_build`（缺省为 `version`）一致。
- **叠层包（`kind: "overlay"`）**：
  - 若提供 `data_dir` 或 `data_file`，只需放置被修改的分片（可仅包含 1 个文件，如 `data/units.json`）及被修改或新增的实体键与字段；
  - 若省略 `data_dir` 与 `data_file` 且包根下不存在 `data/`，则视为空规则补丁（必须至少提供 `assets_manifest`、`compat_dir` 或包根下存在 `compat/`，禁止完全空壳叠层包）。
- **`compat/`**：若配置了 `compat_dir`（或未配置但包根目录存在 `compat/`），其中 `aliases.json` 与 `retired.json` 均为可选文件，缺省视为空表；加载完整包时 `retired.json` 按现有规则合入实体表而不进入活跃 1v1 发牌池。

---

### 声明式行为的执行语义（`behaviors_v1`）

- 除按增益来源绑定外，每个单位与每台匹配的状态机最多绑定一个实例。首次注册时写入 `initial` 和寄存器初值，初始状态不自动执行进入效果。再次收到 `mid_join` 时沿用已有实例，重置逻辑由转换显式声明。
- `bind.kind = "buff_source"` 在整个行为集中最多声明一次。科技、装备和二次伤害提供的每个增益来源各有一个实例，按装配顺序保留独立寄存器、启用标志和范围成员列表。同一增益编号的不同来源也分别计时。存在增益来源时必须提供此绑定。
- 增益实例在提供者的注册位置接收 `fight_start`、`mid_join`、`death`、`tech_enable` 和 `tech_disable`。`buff_switchable`、`buff_unit_owned`、`original_team` 分别检查来源是否受科技禁用影响、是否绑定原编队、单位是否仍属原阵营。`set_buff_enabled` 设置 `enabled` 布尔值，`buff_enabled` 查询当前值。开关本身保留计时和成员，重置由转换指定。
- 周期来源在步首状态机之后、战场技能之前，按原阵营、单位编号和来源顺序接收 `buff_tick`。`buff_trigger_is` 检查 `trigger`（`all`、`around`、`hit`、`be_hit` 或 `damaged`）。`buff:delay_steps` 和 `buff:interval_steps` 读取全局计时来源的整步延迟和间隔，`buff_repeats` 检查间隔是否超出定点零值容差。先累加再扣除阈值可保留余量。`apply_buff` 的 `target` 在此事件可取 `configured`（按配置选择自身或范围目标）或 `members`（保留持续覆盖目标的顺序，再按搜索顺序追加新成员）。
- 事件来源沿用技能命中和受伤结算顺序。`buff_hit` 对应 `hit_units`，仅处理命中的单位并按技能目标域决定附带地形。`buff_counter` 对应 `attacker` 或 `deferred_attacker`，后者在攻击者的增益更新末尾按入队顺序写入。`buff_disables_technology` 读取增益的科技禁用标记。`buff_damaged` 对应 `owner`。增益实例使用默认 `phase`，事件与目标不匹配时拒绝编译。
- `bind.kind = "sources"` 按 `tech_kind` 和 `equipment_kind` 收集本单位已研究的科技和适用的装备（包括组合装备子项）。每台状态机只选一个来源，装备优先，同一最高优先级出现不同来源时拒绝装配。装备胜出时，科技禁用不会暂停该实例，也不会撤销被覆盖科技的常驻属性。
- `source:<path>` 从选中来源读取整数或单元素整数数组，仅供 `sources` 绑定使用。科技和装备的编号独立解析。`equipment_defaults` 补齐装备缺少的字段，`allowed_values` 限制字段可接受的整数。缺字段、类型错误、多元素数组、未引用的约束字段或非法取值都会导致编译失败。
- 每次投递事件时，按 `transitions` 的声明顺序扫描一次。每条规则读取当时的状态和寄存器。状态变化时依次执行旧状态退出效果、转换动作和新状态进入效果。省略 `to` 或指向当前状态时只执行动作。`stop` 默认在指定 `to` 时为真，否则为假。命中且 `stop` 为真时结束本次扫描。
- 属性修正按状态机独立撤销。可见性和运动状态由动作或状态进入效果直接写入，按实际执行顺序以后写入的值为准。属性刷新等动作失败时，模拟返回错误，攻击事件也遵循此规则。
- 每个实例最多持有一个计时器。`schedule_timer` 替换原计时器，`cancel_timers` 取消待触发的计时器。延迟按逻辑步长向下取整，在计时器更新期间登记时扣除当前步，最终至少等待一步。零延迟、负延迟及不足一步的延迟均在下一步投递 `timer_fired`。调度本身不改变运动状态，回调中重新调度也不会在同一步再次触发。
- `schedule_timer.allow_dead` 默认为假，死亡单位跳过新计时器登记。为真时，死亡清理期间也可登记。已登记的回调不因单位死亡而自动取消，仍按触发时的状态匹配转换。
- `physical_domain_is` 判断当前物理域。`set_physical_domain` 切换物理域并同步放置高度层，`set_modifier_domain` 独立切换域条件属性，按修正顺序更新生命上限、当前生命及技能数据。`domain` 的 `base` 指单位基础域，`opposite` 指基础域的相反域（地面或空中），重复设置同一域不产生切换。
- `before_tech_apply` 和 `after_tech_remove` 分别在恢复对应科技数值修正前、撤销后投递，只通知绑定该科技的实例。含 `set_modifier_domain` 的科技在恢复时先于普通科技处理，在撤销时最后处理。上述事件和条件属性动作仅用于科技绑定。
- 科技绑定可声明 `invert_air_targeting`（默认关闭）。若相反域所需的对空能力与主技能基础值不同，则反转主技能的对空能力。科技的 `extra_skill_effect` 为真时也反转独立额外技能的对空能力。这些修正随科技数值一起停用和恢复。
- `initial_order` 控制每台状态机开战时的实例注册顺序。默认 `unit_id` 按单位编号升序，`team_position` 按阵营、初始 Z、初始 X、单位编号升序，`position_id` 按初始 Z、初始 X、单位编号升序，`position` 按初始 Z、初始 X、部署顺序升序，同序保持单位编号顺序。战中新增实例追加，已有实例再次入场保留原序。`after_hit_expiry` 在命中记录过期处理后、建筑碰撞前按注册顺序投递 `tick`。`tick_start` 仍按每步的阵营和当前位置排序。
- `has_target` 检查主技能是否保存 `nearest`（最近目标）或 `attack`（槽位 0 的攻击目标）。`distance_cmp` 对指定目标的二维边缘距离与 `rhs` 作 Q32.32 比较，目标缺失或无法读取时返回假。两种守卫都要求单一主搜敌器，注册时拒绝分组主技能。
- `edge2d` 沿用搜敌距离，扣除双方碰撞半径后下限为零。`signed_edge2d` 用高度差为零的三维长度扣除双方碰撞半径，保留负值。`main_range_q32` 读取当前主武器射程。`fpoint_lt` 要求左值严格小于右值且超出定点容差。
- `life_changed` 在扣血回调处理完受击增益后立即投递，早于命中统计阶段的 `damaged`。只有后者携带实际伤害量。`before_repair` 阶段在 `post_terrain` 结束后、持续维修前按实例注册顺序投递 `tick`。`fight_ending` 在战斗结束清理地形后投递，早于 `fight_end`。
- `fpoint_life_ratio_le` 仅对存活单位计算当前生命与最大生命之比，按 Q32.32 舍入后与 `ratio_q32` 表达式进行容差比较。`life_ratio_le` 保留精确交叉乘法语义。`var_cmp` 的 `fpoint_gt` 仅在左值大于右值且超出定点容差时成立。
- `move_enter_started` 在移动能力开始进入时投递。`move_exit_started` 在退出过渡的基础时长和显形延迟设定后投递，只有此事件允许使用 `reduce_move_exit_time`。动作将 `rate_q32` 限制在 [−1, 0]，把本次过渡的两项时间分别乘以 1 加上该值，不改写下次过渡的基础值。`move_exit_finished` 在退出过渡完成、恢复技能后投递。
- `main_attack_started` 在主技能确定攻击间隔后、安排本次攻击前投递一次。此时写入的属性修正对本次攻击生效。它与每次释放后投递的 `main_attack_performed` 分开。`main_skill_reset` 在主技能退出战斗并释放锁定目标、重置攻击计数时投递。
- 非初始状态可声明 `hit_history`。进入该状态时读取 `window_q32`（秒，向下取整为逻辑步，至少一步）和技能范围 `main`、`extra`（布尔值或科技布尔字段，至少一个为真）。主伤害和二次伤害回调都按技能属性作用域记录单位目标，跳过建筑和忽略装备的额外技能。重复命中刷新该目标的剩余步数。退出状态移除订阅及其全部记录，再次进入时按激活顺序追加。
- 每个单位死亡时，先清理召唤物属性，再按订阅顺序向仍有该目标记录的实例投递 `recent_target_death`。无需持有者打出最后一击。全部死亡处理完毕后，剩余步数减一并清除到期记录。事件可以切换状态或设置寄存器，配合治疗阶段的 `tick` 和 `heal_self` 实现持续回血。
- `share_target_max_life` 仅用于 `recent_target_death`，每次投递每实例至多申请一次。申请消耗对应命中记录，再按死亡单位等级读取 `radius_m_by_level` 指向的 `tech:<path>` 非空整数米数组，超出表长取末项。二维距离在范围内的申请者按状态机分组，平分死亡单位的最大生命，向下取整后以 `minimum` 为每人下限。按订阅顺序结算禁疗和生命上限，剩余份额不再分配。净治疗立刻生效，事件跟在目标死亡及其增益清除事件后。
- `main_hit` 由主技能的主伤害回调按命中效果的注册顺序投递。每次回调只投递一次，不按命中目标数重复，也不要求扣除生命值。额外技能和二次伤害不投递此事件。声明 `extra_skill_effect` 为真的科技不能绑定依赖 `main_hit` 的状态机。可禁用科技受到压制时跳过此事件，已有的寄存器值保留。
- `lethal_hit` 绑定主技能生效、独立额外技能不生效的科技，按命中回调的注册顺序执行。主技能及继承其伤害修正的技能均可触发，包含二次伤害。可禁用科技受压制时跳过投递。按命中顺序跳过建筑，对已死亡且最后伤害来源为技能持有者的单位逐一投递。遇到存活单位或其他来源击杀的单位即结束本次扫描。每次投递完成后再检查下一目标，期间发生的伤害会影响判定。
- `bind.kind = "skill_effect"` 按技能配置绑定，当前支持 `effect = "explosion"`。每个单位优先绑定主技能，否则绑定第一个符合条件的额外技能。`has_skill_effect` 检查配置，`bound_main_skill` 和 `skill_registered` 分别检查绑定槽位与死亡效果注册状态。技能绑定可读取 `skill:damage_basis`、`skill:multiplier_q32`、`skill:splash_q32` 和布尔值 `skill:friendly_fire`。
- `fatal_damage` 在外部致死时投递，`queue_death_effect` 让当前实例按死亡顺序接收 `death_effect`。`invincible` 和 `tech_enabled` 可用于入队判定，执行时重新检查守卫以反映致命命中的后续效果。结算引发的新死亡追加到本步队尾。
- 自爆技能释放时向对应槽位投递 `skill_release`。`self_destruct` 保存剩余生命、清零生命并将当前实例入队，保留当步移动。`create_skill_terrain` 仅可用于绑定技能的 `death_effect`，按当前阵营在最终位置生成技能配置的地形。
- `area_damage` 用于 `death_effect` 时，以持有者最终位置为中心，按原阵营和绑定技能的目标域结算，科技使用主技能目标域。半径可取等级或技能值，换算为毫米后加碰撞半径。`damage` 可用整数或 `{basis, multiplier_q32}`，基数 0、1、2 依次取攻击力、生命上限、自爆前剩余生命（外部致死取零），与 Q32.32 倍率相乘后取整。`chain` 和 `scale_with_tower` 须显式为 `false`。
- `area_damage` 用于 `lethal_hit` 时，在当前目标的位置和物理域立即结算范围伤害。`damage` 为非负整数表达式，等级参数按持有者等级读取。`radius_q32` 为 Q32.32 米的字面量或科技标量，必须对应非负整数毫米。`include_allies` 控制友伤，`scale_with_tower` 控制塔被摧毁后的攻击力修正，`chain` 控制连锁，三者均接受布尔值或科技布尔字段。伤害归属技能持有者，经过护盾和建筑结算，不重复派发技能命中回调。死亡与建筑摧毁按发生顺序并入原命中的结果。
- 启用 `chain` 时，按每次范围伤害的命中顺序跳过建筑，遇到存活单位或未被本次范围伤害击杀的单位即停止选取。对选中的单位逐个重复该范围动作，按深度优先顺序结算。
- `level(tech:<path>)` 引用绑定科技的非空整数数组，按所属单位当前等级从 1 开始索引，高于表长时取末项。缺失、空数组、非整数元素或在单位绑定中使用科技参数都会导致编译失败。
- `before_death_explosions` 按本步死亡顺序在死亡爆炸前投递。`death` 仍在爆炸、召唤和重生处理后投递。`death_effects_active` 要求死亡效果已激活、单位不在行进中且科技未被禁用。
- `after_deployment` 在行进到达后、生产线更新前按注册时的阵营和激活顺序投递 `tick`，转阵营不改变顺序。行进、死亡和重新激活的注册规则与 `late_healing` 一致。
- `below_max_life` 比较当前生命与当前最大生命。`underground` 仅在完成潜入后到开始出土前成立。`heal_self` 仅允许在 `after_deployment` 或 `late_healing` 的 `tick` 使用，接受 `flat` 和 `max_life_rate_q32`，与范围治疗共用生命结算。前者在生产线更新前输出治疗事件，后者在死亡与建筑摧毁事件后输出。
- `late_healing` 在 `before_repair` 后按激活顺序投递 `tick`。开战时行进中的单位不进队列，到达或战中生成时追加。死亡移出队列，重生后追加到队尾。重复激活不会重复注册。
- `heal_area` 仅允许在 `late_healing` 的 `tick` 使用。以来源为圆心按目标检索顺序治疗范围内的友方单位，`radius_q32` 为 Q32.32 米，计入目标半径。`include_air` 允许空中目标，`include_enemies` 允许敌方目标，`units_only` 必须为真。三个标志接受布尔字面量或 `tech:<path>` 布尔字段，绑定时拒绝非布尔值和建筑治疗。
- 范围治疗中每个目标的治疗量为整数 `flat` 加上最大生命乘以 `max_life_rate_q32`，按 Q32.32 合计后截去小数。三项数值参数均接受值表达式，要求非负。治疗受禁疗和最大生命限制，当步生效，仅正净增量生成事件，在同一步的死亡与建筑摧毁事件后输出。
- `tick_mod` 按从零开始的全局战斗步号判断 `step % period == offset`。`period` 为正整数，`offset` 为小于周期的非负整数。周期为 2、偏移为 1 时在第 2、4、6 步等触发，入场、重生或科技开关均不重置周期。`tech_enabled` 在单位未受科技禁用效果影响时成立。
- `after_collisions` 在建筑碰撞后、`post_terrain` 前按注册顺序投递 `tick`。`clear_terrain` 以单位当前位置为圆心，清除双方匹配类型的地形格。`radius_m` 为整米值表达式，`add_collision_floor` 默认为假，为真时加上单位碰撞半径的整米部分。最终半径须在 0 至 2147483647 米之间。动作可直接使用字面量 0。通过 `tech:<path>` 取值时，科技序列化省略的零值字段按缺失处理。
- `clear_terrain.kinds` 通过 `tech:<path>` 引用非空整数数组，按声明顺序处理。0、1、2、3、5 分别表示火、油、雾、酸、沙雾，加载时拒绝未知类型。
- `create_buff_terrain` 在单位当前位置为其当前阵营生成地形，并记录来源单位。`source` 必须为 `tech:<path>`，引用包含半径 `range`（整米）、持续回合数 `rounds` 和 `buff` 的对象。当前支持酸液地形，按回合持续，无秒数倒计时。缺失字段、类型错误或不支持的增益在加载时拒绝。
- `create_shield` 在单位当前位置为其当前阵营创建独立的临时战场护盾，记录来源单位。`radius_q32` 以 Q32.32 米表示，`energy` 为整数，二者均接受值表达式。已生成的护盾不随来源科技停用或来源单位死亡而移除。
- `conceal` 按 `normal`、`disappear`、`stealth`、`hide` 的顺序只提高隐蔽程度，保留已有的更高隐蔽状态。`set_visibility` 直接覆盖当前可见性。

## 视觉与本地化资产清单（`assets/`）

`assets/` 为宿主客户端提供本地化文本、二进制/静态文件索引与可选视觉配置。`mechcore-document` 只负责**薄容器级契约**：校验清单顶层 Schema 版本、跨叠层执行 RFC 7396 合并、将每个相对路径重定基（rebase）至其声明源包（`AssetRef { pack_id, path }`）、强制路径防逃逸与存在性校验，以及统一从目录包或 `.mpack` 归档读取声明文件字节（`LoadedAssets::read_file` / `MechEngine::read_asset_bytes`）。具体的渲染管线、VFX 预设、骨骼绑定与 HUD 排版协议完全由客户端宿主自由演进，不在 `mechcore` 中做强类型锁死。

### 清单文件 `assets/manifest.json`

顶层采用严格校验（`deny_unknown_fields`）。`i18n` 与 `files` 中的相对资源路径一律**相对于该清单文件所在目录**（默认 `<pack_dir>/assets/`）解析，使用正斜杠，禁止绝对路径或 `..` 逃逸：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 必填 | 资产清单 Schema 版本，当前固定为 `1`。 |
| `i18n` | `Map<locale, rel_path>` | 可选 | 语言标签（如 `"en"`、`"zh"`）到相对本地化 JSON 文件路径的映射；加载后合并为 `LoadedAssets.i18n: Map<locale, JsonObject>`。 |
| `files` | `Map<logical_key, rel_path>` | 可选 | 通用逻辑键到相对文件路径的注册表（图标、立绘、3D 模型、音频、字体或宿主数据表），合并时自动重定基为 `{ pack_id, path }` 并作为文件读取白名单。 |
| `visuals` | `JsonObject` | 可选 | 客户端自解释的自由视觉/特效配置对象，按 RFC 7396 跨叠层递归合并，`mechcore` 不校验其内部键名。 |

参考包 `assets/manifest.json` 示例：

```json
{
  "schema_version": 1,
  "i18n": {
    "en": "i18n/en.json",
    "zh": "i18n/zh.json"
  },
  "files": {
    "units.sniper.portrait": "icons/sniper.png",
    "units.sniper.model": "models/sniper.glb"
  },
  "visuals": {
    "defaults": {
      "skills": {
        "projectile": { "vfx": { "preset": "builtin:projectile", "params": { "color": "#ffd166" } } },
        "laser": { "vfx": { "preset": "builtin:beam", "params": { "outer": "#3f78ff", "inner": "#ffffff", "width": 2.0 } } }
      }
    },
    "units": {
      "sniper": {
        "skills": {
          "main": {
            "vfx": { "preset": "builtin:beam", "params": { "outer": "#38bdf8", "inner": "#ffffff", "width": 1.6, "fade_s": 0.25 } }
          }
        }
      }
    }
  }
}
```

### 本地化文件 `assets/i18n/<locale>.json`

多语言文本存放在 `i18n` 映射指向的 JSON 对象文件中，`mechcore` 按 RFC 7396 跨叠层合并每个 `locale` 的 JSON 对象并原样暴露给宿主（推荐按实体语义键分层组织，由宿主负责回退链与 `{field}` 模板插值）：

```json
{
  "units": {
    "brawler": { "name": "格斗机甲", "summary": "高护甲近战突击单位" },
    "sniper": { "name": "狙击机甲", "summary": "超远射程高单发精准火力" }
  },
  "technologies": {
    "sniper": {
      "double_burst": {
        "name": "二连齐射",
        "effect": "主武器单次齐射发射 {projectile_count} 枚弹药。"
      }
    }
  }
}
```

---

## 叠层合并语义（Overlay）

引擎支持在 1 个基础包之上按顺序叠加 `0..N` 个叠层包（通过声明式 Profile 或 `mechcore pack profile set <name> --base <base> --overlay <mod1> --overlay <mod2>` 组合，并用 `--profile <name|file>` 加载）：

1. **基础校验**：基础包必须为 `kind: "pack"`，每个叠层包必须为 `kind: "overlay"`；若叠层包声明了 `extends`，须与基础包的 `id` 完全相等。
2. **规则数据合并（JSON Merge Patch，RFC 7396）**：
   - 将基础包数据装配为单一 JSON 对象后，按传入顺序逐个对每个携带规则数据的叠层包执行递归合并（纯资产叠层包跳过此步）；
   - 当补丁与目标同为 JSON 对象时，按键递归合并：补丁值为 `null` 表示删除目标中的该键（支持实体级移除或可选字段清除）；
   - 当补丁为数组或标量（数字、字符串、布尔）时，**整体替换**目标对应值，避免数组位置歧义；
   - 若叠层包自身提供 `compat/aliases.json` 或 `compat/retired.json`，同样按上述规则合并到对应兼容清单后再执行最终合入。
3. **资产与本地化清单合并（由 `mechcore-document` 执行）**：
   - 仅当基础包或任一叠层包声明 `assets_manifest` 时启用；
   - 按基础包 → 叠层包顺序对 `assets/manifest.json` 执行 RFC 7396 合并，并对相同 `locale` 的 `assets/i18n/<locale>.json` 执行 RFC 7396 合并；
   - **源包路径重定基（Path Rebasing）与载体校验差异**：清单中每一个相对资源路径字段（`i18n.*`、`bundles.*.src`、`model.src`、`portrait`、`icon`）在合并阶段均先相对于各自清单文件所在目录规范化，再绑定其声明源包标识（`(pack_id, normalized_rel_path)`），确保叠层包替换某份本地化文件、图标或模型时指向叠层包自身文件，而未覆盖的其余资产仍指向基础包文件；
   - **存在性与安全校验**：
     - **目录形态**：显式加载资产清单时校验全部引用文件真实存在于对应源包的资产目录内，悬空路径或父目录逃逸一律 fail-closed 拒绝；纯仿真路径不触发资产文件 I/O；
     - **内存/单 JSON 形态（WASM / 测试 / RPC）**：仍强制执行清单 Schema 校验、路径防逃逸规范化、`(pack_id, normalized_rel_path)` 重定基以及随载荷附带的 `i18n` JSON 合并；若调用方一并提供源包文件索引/解析器则同步校验文件存在性，未提供底层文件存储时由渲染宿主按 `(pack_id, normalized_rel_path)` 异步拉取二进制模型/贴图。
4. **最终校验与编译**：全部叠层合并完毕后，再按 `BuildCatalog` 严格 Schema 反序列化并编译为 `CompiledCatalog` 与 `SimulationCatalog`。若任一叠层引入非法字段、类型不匹配、悬空引用或不支持的能力，整次加载立即报错拒绝。

---

## 内容指纹与版本匹配

- **内容指纹（`fingerprint`）**：对完成叠层合并与退役卡合入后的规范 `BuildCatalog` 执行确定性 JSON 序列化（所有映射采用 `BTreeMap` 字典序键排列），计算 32 字节 `blake3` 摘要并编码为 64 位小写十六进制字符串。同一份基础包加相同规则叠层序列（无论是否叠加任意纯资产叠层包）在任何平台得到完全相同的 `fingerprint`。
- **文档构建匹配**：`layout`、`fight`、`state`、`match` 与 MCFR 中的 `game_build` 字段与当前加载包的 `compat_build`（缺省为 `version`）进行匹配；未声明 `game_build` 的文档默认归属当前已加载包的 `compat_build`。

---

## 规范形式

- 所有 JSON 文件采用 UTF-8 无 BOM 编码与 `\n` 行尾；
- 顶层键与实体映射键按字典升序稳定输出，小叶子对象/数组可紧凑单行排布；
- 所有路径字段（`data_dir`、`data_file`、`compat_dir`、`assets_manifest`、`behaviors` 及 `assets/manifest.json` 内全部相对资源路径）一律使用正斜杠相对路径，禁止绝对路径与 `..` 父目录逃逸。

---

## 排除字段

- **运行时状态与用户偏好**：不含随机种子、对局存档、玩家偏好、UI 布局或本地缓存路径；
- **反编译产物与机器路径**：不得引用本地临时工作目录、资产内部数字路径 ID 或宿主绝对路径；
- **非确定性脚本代码**：`data/` 分片仅承载静态声明数据，`assets/` 仅承载声明式引用与预注册 `custom:*` 名称，二者均不包含可执行二进制或内嵌脚本文本；
- **`assets/` 中的战斗数值**：`assets/manifest.json` 不得重复声明生命值、伤害、射程、费用或碰撞半径等战斗数值，避免与 `data/` 形成双份真值。

---

## 待决问题

1. **文档头 `pack` 显式引用字段**：新创作的 Mod 文档应新增 `pack: "<id>@<version>"`（或 `pack_fingerprint`）替代 `game_build` 字段，还是继续复用 `game_build` 槽位？
2. **声明式状态机（`behaviors`）格式**：`behaviors` 指向的 JSON IR 应采用何种定点寄存器模型与事件/动作原语集？
