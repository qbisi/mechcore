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

## 视觉与本地化资产清单（`assets/`）

`assets/` 通过**语义锚点反向绑定**为 `data/` 中的实体与机制提供模型、图标、技能动作、VFX 预设与多语言文案：规则层只暴露稳定语义键（`unit_key`、`skill_key`、`tech_key`、`buff_key` 等），资产清单按同一套语义键反向挂接表现定义。`mechcore-document` 负责校验清单格式、执行跨叠层合并并将每个相对资产路径重定基（rebase）至其声明源包；渲染引擎按需消费合并后的清单。

### 清单文件 `assets/manifest.json`

顶层采用严格校验（`deny_unknown_fields`）。清单内全部相对资源路径（`i18n.*`、`bundles.*.src`、`model.src`、`portrait`、`icon` 等）一律**相对于该清单文件所在目录**（默认即 `<pack_dir>/assets/`）解析，使用正斜杠，禁止绝对路径或 `..` 逃逸：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 必填 | 资产清单 Schema 版本，当前固定为 `1`。 |
| `i18n` | `Map<locale, rel_path>` | 可选 | 语言标签（如 `"en"`、`"zh"`）到相对本地化 JSON 文件路径的映射。 |
| `bundles` | `Map<bundle_key, AssetBundleRef>` | 可选 | 可复用的图集、图标表、模型集合或字体资源声明（含 `kind` 与相对 `src` 路径）。 |
| `defaults` | `DefaultsVisualSpec` | 可选 | 按 `SkillPathKind`（`projectile`、`direct`、`laser`、`sweep`、`around`、`control_beam`、`suicide`、`support`）、地形类型或护盾类型定义的兜底视觉预设。 |
| `units` | `Map<unit_key, UnitVisualSpec>` | 可选 | 单位立绘、模型与骨骼控制器（`rig`）、技能槽视觉/动作绑定（`skills.<skill_key>`）及可选自定义状态表现（`states.<machine>.<state>`）。 |
| `technologies` | `Map<unit_key, Map<tech_key, TechVisualSpec>>` | 可选 | 科技图标，以及激活时作用于所属单位的 `visual_overrides`（如改变主光束粗细/颜色或附加命中特效）。 |
| `equipments` | `Map<equip_key, ModifierVisualSpec>` | 可选 | 装备图标及可选 `visual_overrides`。 |
| `commander_skills` | `Map<skill_key, SkillVisualSpec>` | 可选 | 战场技能图标、部署预警区样式与弹道/落点 VFX。 |
| `officers` | `Map<officer_key, IconVisualSpec>` | 可选 | 军官立绘与图标。 |
| `energy_tower_skills` | `Map<skill_key, IconVisualSpec>` | 可选 | 能量塔技能卡面图标。 |
| `buildings` | `Map<building_key, BuildingVisualSpec>` | 可选 | 双塔、建筑与拦截器的模型与图标。 |
| `buffs` | `Map<buff_key, BuffVisualSpec>` | 可选 | 增益图标、体表/头顶状态特效及可选 `visual_overrides`。 |

核心子结构字段形态（除 `params` 与 `visual_overrides` 允许按预设/点路径承载自由键值外，其余外层字段采用 `deny_unknown_fields`）：

```text
AssetBundleRef     = { kind: "atlas" | "models" | "icons" | "font", src: rel_path }
VfxRef             = { preset: string, fallback?: string, params?: Map<string, JsonValue> }
ModelRef           = { src: rel_path, rig?: string, fallback_rig?: string, scale?: f64 }
AnimSpec           = { type: string, windup_s?: f64, duration_s?: f64, params?: Map<string, JsonValue> }
SkillBindingVisual = { anim?: AnimSpec, vfx?: VfxRef }
DefaultsVisualSpec = {
  skills?  : Map<SkillPathKind, SkillBindingVisual>,
  terrains?: Map<string, VfxRef>,
  shields? : Map<string, VfxRef>
}
UnitVisualSpec     = {
  portrait?: rel_path,
  icon?    : rel_path,
  model?   : ModelRef,
  skills?  : Map<skill_key, SkillBindingVisual>,
  states?  : Map<machine_name, Map<state_name, SkillBindingVisual>>
}
TechVisualSpec     = { icon?: rel_path, visual_overrides?: Map<dot_path, JsonValue> }
ModifierVisualSpec = { icon?: rel_path, visual_overrides?: Map<dot_path, JsonValue> }
SkillVisualSpec    = { icon?: rel_path, telegraph?: VfxRef, vfx?: VfxRef }
BuildingVisualSpec = { icon?: rel_path, model?: ModelRef, vfx?: VfxRef }
BuffVisualSpec     = { icon?: rel_path, vfx?: VfxRef, visual_overrides?: Map<dot_path, JsonValue> }
IconVisualSpec     = { portrait?: rel_path, icon?: rel_path }
```

其中当 `VfxRef.preset` 或 `ModelRef.rig` 使用 `custom:*` 命名空间时，分别必须提供对应的 `fallback` 或 `fallback_rig`（须为 `builtin:*`）。

参考包 `assets/manifest.json` 示例：

```json
{
  "schema_version": 1,
  "i18n": {
    "en": "i18n/en.json",
    "zh": "i18n/zh.json"
  },
  "defaults": {
    "skills": {
      "projectile": { "vfx": { "preset": "builtin:projectile", "params": { "color": "#ffd166" } } },
      "laser": { "vfx": { "preset": "builtin:beam", "params": { "outer": "#3f78ff", "inner": "#ffffff", "width": 2.0 } } }
    }
  },
  "units": {
    "brawler": {
      "portrait": "icons/brawler.png",
      "model": { "src": "models/brawler.glb", "rig": "builtin:standing" },
      "skills": {
        "main": {
          "anim": { "type": "melee_swing", "windup_s": 0.25, "duration_s": 0.6 },
          "vfx": { "preset": "builtin:melee_arc", "params": { "color": "#ff9f43" } }
        }
      }
    },
    "sniper": {
      "portrait": "icons/sniper.png",
      "model": { "src": "models/sniper.glb", "rig": "builtin:turret" },
      "skills": {
        "main": {
          "vfx": { "preset": "builtin:beam", "params": { "outer": "#38bdf8", "inner": "#ffffff", "width": 1.6, "fade_s": 0.25 } }
        }
      }
    }
  },
  "technologies": {
    "sniper": {
      "double_burst": {
        "icon": "icons/tech_double_burst.png",
        "visual_overrides": {
          "skills.main.vfx.params": { "outer": "#a855f7", "width": 2.1 }
        }
      }
    },
    "tank": {
      "high_explosive": {
        "icon": "icons/tech_high_explosive.png",
        "visual_overrides": {
          "skills.main.vfx.params": { "impact_preset": "builtin:explosion_ring", "color": "#f97316" }
        }
      }
    }
  }
}
```

### 视觉解析优先级与命名空间约定

渲染任意实体、技能周期或攻击投射物时，表现配置按以下从低到高优先级确定性合成：

1. **宿主内置几何兜底**：无 `assets/` 时依据 `Timeline` 碰撞半径、高度与阵营色进行程序化渲染；
2. **`manifest.defaults`**：按 `SkillPathKind`、地形类型或护盾类型匹配的包级默认样式；
3. **实体默认定义**：`manifest.units.<unit_key>` 及其 `skills.<skill_key>` / `states.<machine>.<state>`；
4. **活跃修饰器 `visual_overrides`**：依次叠加已激活的 `technologies` → `equipments` → 活跃 `buffs`（同类别按键字典序确定性叠加）；
5. **运行时物理真值覆写**：空间半径（`radius`）、扫射轨迹（`SweepStroke`）、攻击周期起止（`start_tick..=end_tick`）、目标坐标与弹道轨迹始终以 [`Timeline`](../engine/timeline.md) 为唯一真值，不得被静态清单覆盖。

`preset` 与 `rig` 采用带命名空间的标识符：

- `builtin:<name>`：标准参数化预设（如 `builtin:beam`、`builtin:sweep_beam`、`builtin:ring_slash`、`builtin:melee_arc`、`builtin:projectile`、`builtin:standing`、`builtin:turret`）；
- `custom:<namespace>/<name>`：特定宿主预注册的高级程序化渲染器或骨骼控制器。凡声明 `custom:*` 必须同时提供对应的兜底字段（`VfxRef` 提供 `fallback: "builtin:..."`，`ModelRef` 提供 `fallback_rig: "builtin:..."`）；未注册该自定义渲染器或骨骼控制器的宿主必须静默降级至该兜底项而不得报错。

### 本地化文件 `assets/i18n/<locale>.json`

多语言文本独立存放于 `i18n` 映射指向的 JSON 文件中，按与 `data/` 相同的实体语义键层级索引（`units`、`technologies`、`equipments`、`commander_skills`、`officers`、`energy_tower_skills`、`buildings`、`buffs`）：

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

- **模板插值**：文案支持可选 `{field}` 占位符，由消费端从当前已加载规则包（含规则叠层）对应实体字段填充数值；未命中占位符原样保留，纯静态文本同样合法。
- **确定性回退链**：缺失词条按 `目标 locale` → `"en"` → `语义键美化（snake_case 转 Title Case）` 顺序回退。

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
