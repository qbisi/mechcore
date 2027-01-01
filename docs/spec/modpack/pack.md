# 规则包规范（ModPack v2）

## 范围

规则包（`ModPack`）是 `mechcore` 引擎在运行时加载的完整数据单元，封装一场对局与战斗仿真所需的全部静态规则配置（世界常量、单位、建筑、装置、战术项、地图与对局模式）、可选跨版本兼容映射（`compat/`），以及可选前端视觉与本地化资产清单（`assets/`）。

引入 `ModPack` v2 的核心边界：

- **引擎与游戏数据解耦**：核心引擎 crate（`mechcore-modpack`、`mechcore-document`、`mechcore-simulation`、`mechcore-mcfr`、`mechcore-engine`）不内嵌任何具体游戏的数据或版本号；一切规则数据通过运行时加载的 `ModPack` 注入。
- **规则纯净性（零数字 ID、零本地化文案、全十进制）**：`rules/` 目录下的全部实体与跨表引用均使用规范蛇形标识（`slug`），不包含数字实体 ID、自然语言展示文案或原始 Q32.32 定点大整数。未提供 `compat/native_ids.yaml` 的规则包由编译器按各命名空间字典序确定性合成致密数字序号（`1..=N`），使原创与第三方规则包零负担运行。
- **确定性与可复现性**：相同的基础包与规则叠层序列编译出完全一致的 `CompiledRules` 与 `blake3` 内容指纹（`fingerprint`），支撑回放校验、跨端联机与多包并存对比。
- **规则与表现分离（统一载体、独立校验）**：
  - `mechcore-modpack` 负责 `rules/`、`compat/` 与 `assets/`（清单结构校验、源包路径重定基与 RFC 7396 叠层合并）的静态解析；
  - `mechcore-simulation` 与 `mechcore-mcfr` 只读取编译后的规则目录，完全忽略 `assets/`；`assets/` 的任何变更均**不影响** `fingerprint`；
  - 既支持自创完整包将 `rules/` 与 `assets/` 一体化打包，也支持在纯规则基础包之上叠加**纯资产叠层包（Asset-only Overlay）**。

与本格式族其余文档的分工：

- [`unit.md`](unit.md)：定义 `rules/entities/{units,structures,contraptions}/` 中单位、建筑与装置的静态战斗与经济配置，以及内联 `skill_slots` 与 `technologies`；
- [`skills.md`](skills.md)：定义内联技能管线（`SkillSpec`）、槽位挂载契约（`SkillSlotSpec`）、统一效果原语（`effects: Effect[]`）与共享结构（`UnitFilter`、`BuffSpec`、`TerrainKind`）；
- [`fsm.md`](fsm.md)：定义编译期类型化行为模板（`rules/behaviors/*.fsm`）与 L3 声明式战斗状态机（`Effect::Behavior`）契约；
- [`architecture.md`](../simulation/architecture.md)：定义仿真单帧推进序、三通道属性求值、确定性不变量与保真边界；
- [`layout.md`](../document/layout.md)、[`state.md`](../document/state.md)、[`match.md`](../document/match.md)、[`fight.md`](../document/fight.md)、[`action.md`](../document/action.md)：定义消费 `ModPack` 实体名称与规则的文档格式；
- [`timeline.md`](../engine/timeline.md)：定义前端回放时间轴如何以语义键关联本规范中的 `assets/` 视觉与本地化清单；
- [`migrate.md`](../mechcore/migrate.md)：定义 `compat/aliases.yaml` 驱动的历史文档迁移规则。

---

## 目录布局与分发形态

一个完整的 `ModPack` v2 支持三种等价载体：

1. **目录形态**（开发、本地加载与版本控制默认形态）；
2. **单文件归档形态（`.zip`）**（发布、CLI 安装与浏览器拖放导入形态，标准 ZIP 归档）；
3. **单 JSON 形态**（合并后的规则树 JSON，或含清单、规则与可选资产清单载荷的内存包，用于 WebAssembly、测试与 RPC 传输）。

目录形态约定如下（作者源文件统一采用受限 YAML 1.2 `.yaml` 与行为模板 `.fsm`，禁止混留或回退读取遗留 `.json` 源文件）：

```text
<pack_dir>/
├── pack.yaml                         # 必填：规则包清单（Manifest，schema_version: 2）
├── rules/                            # 完整包必填；纯资产叠层包可省略
│   ├── world.yaml                    # 必填：全局仿真常量（7 项世界标量）
│   ├── entities/
│   │   ├── units/                    # 必填：每单位单文件（含内联 skill_slots 与 technologies）
│   │   │   └── <unit>.yaml
│   │   ├── structures/               # 必填：基地能量塔（tower，含模板、强化等级、倒塔减益与设施 actions/upgrades）与可部署防御建筑（fortification）
│   │   │   ├── templates/<tpl>.yaml  # 可选：单层建筑模板（如 standard_tower.yaml）
│   │   │   └── <structure>.yaml
│   │   ├── contraptions/<slug>.yaml
│   │   ├── equipments/<slug>.yaml
│   │   ├── perks/<slug>.yaml
│   │   └── tactics/<slug>.yaml
│   ├── behaviors/                    # 可选：编译期类型化状态机模板（整体替换，规范树参与规则指纹）
│   │   └── <template>.fsm            # skill 或 movement 状态机源文件
│   └── maps/                         # 物理地图及可选单层模板
│       ├── templates/<tpl>.yaml      # 可选：单层地图模板（如 standard_1v1.yaml）
│       └── <map>.yaml
├── modes/
│   └── <mode>/
│       ├── mode.star                 # Starlark 唯一入口
│       └── <slug>.star               # 可选，同模式辅助模块（如 economy.star / opening.star / reinforcements.star / unit_cards.star / pool.star）
├── compat/                           # 可选（原创包与参考包完全省略）
│   ├── native_ids.yaml               # 可选：原生数字 ID 与回放/编排兼容映射表
│   └── aliases.yaml                  # 可选：历史实体 slug 重命名映射表
└── assets/                           # 可选：前端视觉与本地化资产（仿真内核与指纹忽略）
    ├── manifest.yaml                 # 视觉/动作/VFX/文件语义绑定清单
    ├── i18n/                         # 多语言展示名称与效果说明
    │   ├── en.yaml
    │   └── zh.yaml
    ├── models/                       # 可选：3D 模型或网格资源
    └── icons/                        # 可选：单位立绘、科技与技能图标
```

当包仅通过单一合并规范 JSON 提供规则时，可在 `pack.yaml` 中使用 `rules_file` 指向该单 JSON 文件，替代 `rules_dir` 目录树；`rules_dir` 与 `rules_file` 互斥，完整包未显式声明时默认读取 `rules/` 目录。

### 单文件归档形态（`.zip`）

使用标准 ZIP。包根目录须包含 `pack.yaml`，禁止遗留 `pack.json`。目录、磁盘 ZIP 与内存 ZIP 共用同一套 YAML、FSM 解析与路径校验逻辑。

- 磁盘路径用 `repo.zip#packs/example`，内存加载用 `ZipSource { bytes, subdir }`。基础包和每个 overlay 可分别指定目录。
- 先按 ZIP 根目录解析。目标下没有清单且所有条目共享唯一顶层目录时，再去掉这一层（例如 GitHub 的 `mechpacks-master/`）解析。省略选择器时同样适用，不递归搜索清单。
- 选择器只接受以正斜杠分隔的相对目录，禁止空段、`.`、`..`、反斜杠、冒号、`#` 与 NUL。路径检查、条目数和声明解压总量限制覆盖整个 ZIP，文件计数、读取与安装只针对选中目录。

加载与解压 `.zip` 须遵循以下 fail-closed 安全与确定性约束：

- **路径安全**：归档内全部条目须使用正斜杠相对路径，禁止绝对路径、反斜杠、`..` 父目录穿越、NUL 字节、重复规范路径与符号链接（symlink）；
- **资源上限**：强制限制最大条目数（`4096`）、单份配置条目解压体积（`32 MiB`）与整包解压总字节数（`128 MiB`），按实际读取解压字节数计数而非轻信 ZIP 头字段；

### 受限 YAML 1.2 作者源格式契约

所有规则包作者 `.yaml` 源文件（`pack.yaml`、`rules/**/*.yaml`、`compat/*.yaml`、`assets/manifest.yaml` 与 `assets/i18n/*.yaml`）均使用独立实现的受限 YAML 1.2 读取器直接解析为规范 JSON 值树，遵循 fail-closed 约束（报错给出文件路径、1 基行列号与键路径，并强制最大嵌套深度上限 `64`）：

1. **禁止高级与歧义语法**：拒绝锚点（`&a`）、别名（`*a`）、合并键（`<<`）、标签（`!tag` / `!!str` / `!`）、隐式空键、容器键（映射或序列作键）、多文档流（`---` 第二文档）与流尾多余输入。
2. **对象键与重复键**：标量映射键按解码后文本直接入树（如 `2`、`true`、`null` 均为字符串键）；转义后等价的重复键（含 `2` 与 `"2"`）一律 fail-closed 拒绝，绝不后写覆盖。
3. **整数键区分**：`02` 与 `2` 在语法层保留为不同键文本，不自动隐式合一。
4. **受限隐式类型推断**：仅小写裸 `true` / `false` 与合法 JSON 十进制数字推断为布尔或数值；YAML 1.1 布尔/数字拼写（如 `TRUE`、`on`、`yes`、`01`、`.5`、`+2`、`0x10`）一律保持字符串文本。
5. **引号与块文本语义**：单引号、双引号与块标量（`|`、`>` 及其缩进/裁剪修饰）永远保留为字符串（含空字符串 `''`、`""`、`|-`）。
6. **显式空值与禁止隐式缺值**：仅小写裸 `null` 解析为空值（用于叠加层删除键或可选空字段）；`~` 与 `Null` 保持文本；缺值（如 `a:`、`a: # comment`、`{a: }`）及空序列项（`-` 后无值）一律拒绝。
7. **有限数值边界**：非有限数值拼写（如 `.nan`、`.inf`、`+.inf`、`-.inf`、`NaN`、`Inf` 等）及超出范围的数字字面量直接报错，不回退为字符串或近似值。
8. **基础包与叠层同构解析**：同一份受限 YAML 文本在基础包与叠层包中始终生成完全一致的数据树，不依赖目标字段 Schema。
9. **规范 `slug` 保留字**：所有规范实体/模式/行为/槽位/增益/地图/场景等 `slug`（含文件名主干、嵌套定义与引用）满足 `^[a-z][a-z0-9_]{0,63}$` 且禁止使用保留字 `true`、`false`、`null`（普通展示文案与外部复合标识符不受此限制）。

> 工具自维护的本地管理文件（`<pack_home>/profiles/<name>.json`、独立 `*.profile.json`、`.mechcore-install.json`、`sources.json`、`cache/sources/<name>.json`）、`rules_file` 单文件合并规则以及内存/RPC JSON 协议继续使用 JSON。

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
├── packs.lock                     # GitHub 输入的版本锁
├── cache/github/<sha256>.zip      # 按归档内容缓存的只读快照
├── active-profile                 # 可选默认激活的命名 profile 名称（由 `pack profile use` 维护）
├── sources.json                   # 已登记远程源清单（默认空数组，零内置商业源）
└── cache/sources/<name>.json      # 显式刷新缓存的静态源索引快照
```

### 声明式 Profile 与逻辑引用解析规则

命令行 `--profile <target>`、环境变量 `MECHCORE_PROFILE` 与 `<pack_home>/active-profile` 按顺序生效（`--profile` > `MECHCORE_PROFILE` > `active-profile` > CLI 默认值），统一承载「1 个基础包 + 0..N 个有序叠层」的配置栈。Profile JSON 文件格式如下：

```json
{
  "schema_version": 1,
  "base": "my-pack@1.0.0",
  "overlays": ["hd-assets@1.0.0"]
}
```

`<target>` 按以下规则无歧义解析：

- 若以 `github:` 开头，由 CLI 按下述版本锁解析（Profile 的 `base` 与每个 `overlays` 条目也适用），保存命名 Profile 时保留原始引用。
- 若 `<target>` 为 `.json` 文件路径，则读取为声明式 Profile JSON（文件内显式相对路径相对该 `.json` 所在目录解析，逻辑引用从 Pack Store 解析）；
- 否则若 `<target>` 含路径分隔符（`/` 或 `\`）、以 `.` 开头、以 `.zip` 结尾（可附加 `#子目录`）或本地文件系统已存在对应文件/目录，则作为单包路径直接加载（等价于 `{base: <target>, overlays: []}`）；
- 否则先在 `<pack_home>/profiles/<target>.json` 中查找同名声明式 Profile；若不存在，再按 `<id>` 或 `<id>@<version>` 在 `<pack_home>/packs/` 中查找已安装基础包（省略 `@<version>` 时按分段版本号选取最新已安装版本）；
- 本地逻辑引用未命中时返回用法错误（退出码 `2`），不会尝试远程解析。

### GitHub 分支与版本锁

CLI 使用 `github:owner/repo[/branch][#subdir]`。省略分支时跟踪仓库默认分支。分支可含斜杠，路径段支持 ASCII 字母、数字、点、下划线和连字符。省略目录时从 ZIP 根目录加载。需要数据包且无其他配置时使用 [CLI 默认 GitHub 引用](../../../crates/mechcore/default-profile)。网络与锁管理仅在 CLI 实现，底层引擎读取已解析的本地 ZIP。

`<pack_home>/packs.lock` 是版本为 `1` 的 JSON 对象（`version` 和 `inputs`）。`inputs` 以去掉 `#subdir` 的 GitHub 引用为键，每项记录完整提交 `rev` 和 ZIP 字节的 `sha256`。同一输入下的所有子目录共享快照。省略分支与显式指定分支是两个独立输入。

首次解析查询分支头，按提交下载 ZIP。后续读取校验缓存，缺失时只按锁中的提交补取并校验 SHA-256。锁损坏或摘要不符均报错。显式执行 `pack update` 才重新查询已锁定的分支。更新 Profile 时先验证完整组合，再原子替换锁文件。已安装的数据包副本与分支锁独立。

### 静态源配置与索引格式

远程包源是一份托管在静态 HTTPS（测试允许 `file://`）上的 `index.json`，无需中心化后端服务：

- **源配置 `sources.json`**：`{"schema_version": 1, "sources": [{"name": "<name>", "url": "<url>"}]}`，也支持通过环境变量 `MECHCORE_PACK_SOURCES="name=url,..."` 注入临时只读源；
- **静态索引 `index.json`**：顶层包含 `schema_version`（`1`）、可选 `generated_at` 与 `packs` 数组；每条记录声明 `id`、`version`、`kind`（默认 `"pack"`）、可选 `compat_build` / `extends`、`capabilities`、`url`、`sha256`（64 位小写十六进制）、可选 `fingerprint`（完整包为 64 位小写十六进制 `blake3` 摘要）与可选 `size_bytes`；
- **双重校验与多源消歧**：从源安装 `.zip` 时强制校验下载字节的 `sha256` 与解压编译后的规则 `fingerprint`（若索引声明）；多个源同时提供同一 `<id>[@<version>]` 且未指定 `--source <name>` 时 fail-closed 拒绝。

---

## 完整字段形态

### 清单文件 `pack.yaml`

`pack.yaml` 采用严格校验（`deny_unknown_fields`），未知字段一律拒绝（目录或 `.zip` 根目录若存在遗留 `pack.json` 或与 `pack.yaml` 共存，一律 fail-closed 拒绝）：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 必填 | 清单与规则树 Schema 版本，固定为 `2`；不支持的版本直接拒绝。 |
| `kind` | 字符串 | 可选 | 取值 `"pack"`（默认，完整基础包）或 `"overlay"`（叠层修改包，可修改规则、兼容表、资产或组合）。 |
| `id` | 字符串 | 必填 | 规则包规范标识，非空且仅允许小写 ASCII 字母、数字、`-` 与 `_`（`[a-z0-9_-]+`，如 `reference`、`standard_1v1`）。 |
| `version` | 字符串 | 必填 | 非空版本标识字符串（如 `1.0.0`）。 |
| `name` | 映射 | 可选 | 多语言展示名（`en` / `zh` 键值映射）。 |
| `description` | 字符串 | 可选 | 规则包简述。 |
| `compat_build` | 字符串 | 可选 | 与对局/回放文档 `game_build` / `build` 字段对齐的兼容构建标识（指定时不得为空）；省略时回退为 `version`。 |
| `extends` | 字符串 | 可选 | 仅用于 `kind: "overlay"`（`kind: "pack"` 禁止声明）：声明目标基础包 `id`（须满足 `[a-z0-9_-]+`，加载器校验与实际基础包 `id` 一致；省略表示可叠加于任意基础包）。 |
| `rules_dir` | 字符串 | 可选 | 相对包根目录的规则树目录路径，完整包默认 `"rules"`；不得为空、含 NUL 字节、反斜杠、`..` 或绝对路径。与 `rules_file` 互斥。 |
| `rules_file` | 字符串 | 可选 | 相对包根目录的单文件合并规则 JSON 路径；路径安全约束同 `rules_dir`，与 `rules_dir` 互斥。 |
| `compat_dir` | 字符串 | 可选 | 相对包根目录的兼容映射目录路径（若存在则读取可选的 `native_ids.yaml` 与 `aliases.yaml`）；显式声明时目录必须存在。 |
| `assets_manifest` | 字符串 | 可选 | 相对包根目录的前端视觉与本地化清单路径（惯例为 `"assets/manifest.yaml"`，须以 `.yaml` 结尾）。仿真内核与规则指纹忽略该路径内容。 |
| `capabilities` | 字符串数组 | 可选 | 声明本包依赖的引擎能力集（默认且仅支持 `["builtin_v2"]`）。出现引擎不支持的能力名时 fail-closed 拒绝。 |

#### 规则顶层 `schema_version` 与清单对齐规则

- **无清单独立规则 JSON**：通过 `PackRules::from_json` 或无清单内存加载读取合并规则 JSON 时，顶层**必须**显式声明 `"schema_version": 2`（无静默默认值回退；缺失或不支持的版本一律 fail-closed 拒绝）。
- **带 `pack.yaml` 清单加载**（目录 `rules_dir`、单文件 `rules_file` 或内存 `manifest + rules`）：规则对象省略顶层 `schema_version` 时自动继承 `pack.yaml` 的 `schema_version`；若规则对象同时重复声明 `schema_version`，其值必须为整数且与清单 `schema_version` 完全相等，否则 fail-closed 拒绝（内存加载同时校验规则 `build` 若存在则须等于清单有效 `compat_build`）。

完整基础包 `pack.yaml` 示例（零 `compat/` 原创参考包，省略等于默认值的 `kind`、`compat_build`、`rules_dir`、`capabilities`）：

```yaml
schema_version: 2
id: reference
version: 1.0.0
name:
  en: Reference Pack
  zh: 参考规则包
description: Minimal self-contained synthetic ModPack for core engine tests and mod authoring.
assets_manifest: assets/manifest.yaml
```

### 全局规则文件 `rules/world.yaml`

`rules/world.yaml` 仅承载整场战斗共享的 7 项全局数值常量（全部采用可读十进制，禁止原始 Q32 整数、构建版本号与具体塔/地图布局）：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `tick_rate` | `u32` | 逻辑仿真帧率（Hz，须 `> 0`，标准为 `20`）。 |
| `max_fight_ticks` | `u32` | 单场战斗最大逻辑步数（须 `> 0`，标准为 `2360`）。 |
| `default_research_limit` | `u32` | 单位默认同时可研究的科技上限（须 `> 0`；单位文件省略 `research_limit` 时沿用此值）。 |
| `super_deployment` | `{ travel_time, life_rate }` | 侧翼快速部署的行进时长（秒）与行进期间生命上限修正倍率。 |
| `core_score_rates` | `{ support, rebirth, team_changed }` | 非初始部署存活单位（召唤/产出、重生、易主）的核心伤害倍率（十进制，经向零截断量化为 Q32.32）。 |
| `ground_fire` | `{ damage, interval }` | 地面火焰每跳基础伤害与跳动间隔（秒）。 |
| `experience` | `{ assist_kill_exp_rate, assist_exp_range }` | 助攻经验比例与助攻有效范围（米）。 |

### 地图文件 `rules/maps/<map>.yaml` 与单层模板（`templates/`）

`rules/maps/templates/<slug>.yaml` 与 `rules/entities/structures/templates/<slug>.yaml` 共用同一套单层模板展开规则：

1. 先按顺序以 RFC 7396 合并基础包与全部叠层（叠层可覆写或以 `null` 删除模板或实体）；
2. 按类别解析实体根字段 `template: <slug>`：递归合并对象、数组整体替换、`null` 删除继承键；
3. 模板不得声明 `template`（拒绝自循环与嵌套继承），实体不得引用缺失或跨类别模板；
4. 展开完成后立即剥离瞬态 `templates` 节，模板不参与实体 ID 分配；导出的合并规则树与 `blake3` 指纹仅包含展开后的规范实体，重新加载完全等价。

每张物理地图为独立受限 YAML 文件（全包至少定义 1 张地图，每张物理地图独立编译，不依赖 `primary_mode` 或“首张地图代表全部地图”假设），统一使用水平世界坐标 `(x, y)`（整米；仿真时映射 `y -> z`）：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `template` | `string`（仅展开前） | 可选：引用同类别 `rules/maps/templates/<slug>.yaml`。 |
| `regions` | `Map<slug, { type, x, y, width, height }>` | 必填非空：独立具名矩形区域；`type` 为 `"main"` 或 `"flank"`，`width > 0` 且 `height > 0`。 |
| `slots` | `Map<slug, { facing, regions }>` | 必填非空：玩家/敌我无关的具名席位；`facing` 为 `"north" \| "south" \| "east" \| "west"`，`regions` 为非空区域 slug 列表（单席位内不可重复，跨席位允许共享；当前 1v1 执行器仅绑定标准双席位南北对向，超出能力时在执行绑定处 fail-closed 拒绝）。 |
| `structures` | `Map<instance_id, { type, slot, x, y }>` | 可选（默认 `{}`）：地图内唯一的固定建筑实例；`type` 须引用 `kind: "tower"` 建筑，`slot` 须引用已声明席位，同图建筑坐标不得重叠。 |
| `structure_order` | `string[]` | 可选（非空时须为 `structures` 键的精确排列）：显式声明地图级注册与原生映射顺序，消除对 JSON 键排序的依赖；省略时按 `(slot.facing, x, y)` 空间顺序确定性排列。 |
| `crystals` | `{ x, y, radius, collider_priority, life, strength }[]` | 可选（默认 `[]`）：中立地图晶体列表，按地图表顺序排布；`x`、`y` 与 `radius` 均为整米整数（`radius >= 0`），`collider_priority` 取值 `1..=16`。 |

### 实体目录（`rules/entities/`）与模式目录（`modes/<mode>/`）

- **`rules/entities/equipments/<slug>.yaml`**：`equipments` 映射（`<slug> -> { card?, economy?, filter?, deferred?, effects? }`），`card` 仅含 `supply`，`economy` 含可选 `round_supply` / `upgrade_supply`（与专精经济修正语义一致：穿戴于有效场上编队时生效），`filter` 为可选 [`UnitFilter`](skills.md#共享结构定义)，`deferred: bool`（默认 `false`）标记须由仿真器 fail-closed 拒绝但保留对局经济元数据的条目，`effects` 为 [`Effect[]`](skills.md#统一效果原语effects)。
- **`rules/entities/perks/<slug>.yaml`**：`perks` 映射（`<slug> -> { core_hp_delta? | supply?, economy?, grants?, filter?, deferred?, effects? }`）；每条特长（Perk）须恰好声明 `core_hp_delta`（开局专家，含显式 `0` 与有符号值）或 `supply`（普通增援卡，非负整数，含显式 `0`）之一，二者严格互斥；`economy` 仅保留纯经济修正字段（`round_supply`、`first_round_supply`、`shop_buy_count`、`shop_unit_level`、`equipment_slots`、`unlock_supply`、`unit_supply`、`upgrade_supply`、`technology_supply` 与适用单位清单 `units`），与战斗 `filter` 严格区分；所有定时与获得时发放统一由强类型 `grants[]` 声明——每项恰好声明一种时机（`round: >= 1`、`every_round: true` 或 `on: "acquire"`）与一种奖励（`unlock`、`unit` [可选 `level`，默认 `1`]、`equipment` [可选 `count`，范围 `1..=64`，默认 `1`]、`random_equipment` [非空候选池] 或 `tactic`），冲突时机、非法等级/数量、空池、未知/非可部署引用及执行器未覆盖组合（如 `on: "acquire"` 搭配 `random_equipment`、开局专家上的 `on: "acquire"` 或 `every_round` 搭配 `unlock`）一律 fail-closed 拒绝；`deferred: bool`（默认 `false`）将须 fail-closed 拒绝的非经济战斗条目与空 `effects[]` 的纯经济条目区分开。单位专属改型（Variant）不再使用旧 `rules/entities/specialists/`（加载器显式拒绝该目录），而是内嵌于所属单位文件 `rules/entities/units/<unit>.yaml` 的 `variants` 映射中（外部统一以 `<unit>.<variant>` 引用，详见 [`unit.md`](unit.md)）。
- **`rules/entities/tactics/<slug>.yaml`**：`tactics` 映射（`<slug> -> { cooldown: { initial, spent }, card?, deployment?, effect }`）；部署阶段指令技能通过 `effect: { category: "deployment_action", action: "recovery"|"redeploy"|"training" }` 自描述；作用范围形状与半径统一由 `deployment.shape` 推导，不在 `effect` 中重复声明。
  - **部署约束（`deployment`）**：除 `deployment_action` 外均必填；`positions > 0`；`map_rule` 取 `"overlap" | "center" | "contained"`；可选 `tower_exclusion_radius >= 0`（整米）；`shape` 为标记联合：`circle { radius > 0 }`、`random_circle { 0 < radius < outer_radius }`、`line { width > 0, length > 0 }` 或 `path { width > 0, max_segment > 0 }`（均以整米计）。
  - **效果数值边界**：所有速度（米/秒）与时间（秒）参数须有限、非负且可表示为 Q32.32；`damage` 须 `damage ∈ 1..=i32::MAX`、`count ∈ 1..=1024`（可选 `crosses_shields`、`direct_hit` 默认 `false` 及可选 `buff`）；`buff` 须 `shield_damage ∈ 0..=i32::MAX`（默认 `0`）与合法 `buff: BuffSpec`；`shield` 须 `energy ∈ 1..=i32::MAX`；`support` 须引用已声明的 `unit` 并声明 `max_count`、`per_time`、`appear`、`start_time` 及可选 `move_speed` / `move_time` / `create_interval`；`waypoint` 仅依赖 `deployment`。
  - **地形与跨回合约束（`category: "terrain"`）**：必填 `kind: TerrainKind`、`count ∈ 1..=1024` 与 `start_time`（秒）；`rounds` 默认 `1`（须 `>= 1`）；可选 `move_speed`（米/秒）、`move_time`、`interval`、`life_time`、`fire_life_time`（秒）默认 `0`（正值 `life_time` 须在 Q32.32 量化后仍 `> 0`）；`oil` 必须提供**在 Q32.32 截断量化后仍严格大于零**的 `fire_life_time`（如 `1e-12` 量化归零被拒绝，可表示的亚步长正值允许），用于点燃后的火场。
  - **跨回合留场与多源共存**：
    - 跨回合地形持久化（`rounds > 1`）**仅**支持 `deployment.shape.type == "line"` 的 `oil` 技能，且 `rounds ∈ {1, 2}`（`rounds == 2` 时保留至下回合，经 1 回合结算后到期）；任何非 `line` 形状油污、非 `oil` 地形或 `rounds > 2` 在编译期一律 fail-closed 拒绝；
    - 同一规则包允许多个 `shield` 技能与多个可恢复跨回合 `oil` 技能（`line` + `oil` + `rounds == 2`）共存，编译器将其推导为技能集合而非单值覆盖；布局/录制中的留场条目保留各自真实的技能 `name`，按对应源技能的独立规格校验与恢复；
    - 留场油污的 5 米网格尺寸由源技能 `deployment.shape` 半径（`line.width`）经圆格模板推导，并受 **32 格上限**约束（超过 32 格的跨回合油污技能在目录编译期 fail-closed 拒绝）；有效 `sub_index` 范围为源技能的 `0..count`。
  - **护盾拦截与地形裁剪**：下落中的地形效果可被任一方的护盾拦截；拦截后不生成地形，若声明 `buff: BuffSpec`，则以拦截点为中心对范围内未受己方护盾保护的单位施加该效果，来源保留为施放技能。正常落地时按 5 米网格裁去护盾覆盖区域。
- **塔建筑托管设施行动与升级**：`rules/tactics/facilities.json` 已废弃并由加载器显式拒绝；设施行动（`actions`）与设施升级（`upgrades`）直接定义在对应 `kind: "tower"` 建筑文件内（详见 [`unit.md`](unit.md#1-基地能量塔kind-tower)），编译期按全局唯一 `slug` 派生索引，确保单一真源。
- **自动导出命名阵营修正（`side_modifiers`）**：引擎在规则校验与目录编译期直接从 `perks`、单位 `variants`、`structures.*.upgrades` 与 `structures.*.actions` 中所有具备战斗存在（`effects` 非空或绑定副武器）的条目自动导出命名阵营修正表（独立加载合并规则树可重建同一张表），并强制校验跨表战斗修正 slug 全局唯一（重名歧义一律 fail-closed 拒绝）；空 `effects[]` 且无副武器的纯经济实体不进入战斗修正表，在 `layout` 中引用时按纯经济项显式拒绝。
- **`modes/<mode>/mode.star`** 是模式目录的唯一 Starlark 入口。模式目录仅包含 `mode.star` 与可选同目录辅助模块 `<slug>.star`，不再包含任何 `.yaml`/`.json` 业务文件（残留旧 `mode.yaml`、`economy.yaml`、`opening.yaml`、`reinforcements.yaml` 或旧模式删除标记 `modes/<slug>.yaml` 时加载器显式报错）。可用 `load("economy.star", ...)` 引用同目录的 `<slug>.star`。合并规则树与 `rules` RPC 在 `modes.<mode>.scripts` 按文件名保存完整 UTF-8 源文（不附加初始化结果或运行时 IR），源码参与规则指纹；磁盘目录、`.zip` 归档与合并 JSON 使用同一份合并源码。空白文件、非法文件名与缺失入口在规则加载时拒绝。
  - **叠层合并与删除语义**：叠层按 `modes.<mode>.scripts.<file>.star` 同名整文件替换，可只覆盖单个辅助模块（如仅替换 `economy.star` 或 `pool.star`）；叠层中若某辅助脚本 `modes/<mode>/<file>.star` 内容修剪空白后为 `delete`（JSON 叠层中对应值为 `null`），则从合并脚本集移除该文件；叠层中若顶层文件 `modes/<mode>.star` 内容修剪空白后为 `delete`（JSON 叠层中 `modes.<mode>: null`），则删除整个模式（同叠层同时出现 `modes/<mode>.star` 与 `modes/<mode>/` 目录时冲突拒绝）。
  - **模块图与沙盒求值**：`mechcore-mode` 独占 Starlark 依赖，只从合并后的源码表加载模块。缺失引用、循环、超过 32 层的依赖链、入口不可达的模块及求值错误均导致模式编译失败。模块求值后冻结并跨对局共享。每次求值使用独立环境，设置一百万 tick 和 16 MiB Starlark 堆预算，这两项不等同于进程资源上限。
  - **静态声明与初始化（`initialize(mode)`）**：入口定义 `initialize(mode)`，构造模式时在独立事务草稿上执行一次并返回 `None`（失败丢弃草稿、不发布半成品，运行期不重复注册）。`mode` 提供四个子命名空间，作者可自由组织表、常量与循环生成声明：
    - `mode.economy`：`set_technology_repeat_step(step)`、`set_reinforce_decline(supply)`、`set_round_supply(first, increase, max)`；
    - `mode.opening`：`set_default_scenario(scenario)`、`set_scenario_defaults(slots?, structure_groups?, centers?, core_hp?, max_round?)`、`add_scenario(slug, map, slots?, structure_groups?, centers?, core_hp?, max_round?)`、`add_structure_group(slug, [(structure, x, y), ...])`、`add_starter(slug, units, core_hp_delta = 0)`、`add_specialist(perk, core_hp_delta = None)`；
    - `mode.reinforcements`：`set_counts(ordinary, unit)`、`add_unit_card(unit, squads, level, from_round, supply, slug = None, retired = False)`、`set_unit_decline_supply(round, supply)`、`add_unit_pool(slug, rounds, decline_supply = None)`、`set_weights(round, [w1, w2, w3, w4])`、`add_prevented(card, units)`、`override_unit_cost(unit, supply, upgrade, unlock = 0, tech_step = 0, tech_cap = 0)`；
    - `mode.catalog`：查验自动发现普通卡（`cards()`、`contains(card)`、`category(card)`、`owner(card)`、`supply(card)`、`level(card)`、`repeatable(card)`）及配置例外（`exclude(card)`、`override_supply(card, supply)`、`override_repeatable(card, repeatable)`）。
  - **收齐后统一校验与确定性绑定**：`initialize(mode)` 返回后，宿主对前向引用（`default_scenario`、场景 `structure_groups`、池 `unit_decline_supply`）、重复声明、保留字、实体存在性、可部署性与等级边界、开局专家与普通卡互斥及原生兼容 ID 映射（`starters`、`maps` [场景]、`opening_groups.structure_groups`、`unit_round_pools`、`unit_cards`）执行统一校验与字典序确定性绑定；脚本注册顺序不影响 ID、开局与发牌结果。

### 标准模式普通增援脚本

普通候选来自声明 `supply` 的 Perk 和 Variant（含零费用），以及声明 `card` 的装备和战术。有效费用按下界 0、50、100、200 推导一至四级。改型默认不可重复，其余类别默认可重复。模式在 `initialize(mode)` 中经 `mode.catalog` 校验引用并覆盖例外。单位增援、权重、退款和原生随机流由驱动维护。

入口除 `initialize(mode)` 外还须导出以下三个函数。模块内可将实现分到 `pool.star` 并在入口显式绑定。运行时通过规范卡名访问只读 `catalog` 的 `category(card)`、`level(card)`、`repeatable(card)`、`group(card)` 和改型专用的 `owner(card)`。分组按原生卡 ID 排序。

- `refresh(catalog, pool, players, rng, round)` 在普通轮抽牌前执行，返回 `None`。蓝红双方分别提供发牌前的 `has_unit(unit)`、`investment(unit)`、`total_investment()`。只有刷新可调用 `rng.index(n)`，正整数上限为 2147483647，返回半开区间 [0, n) 的索引。单候选也消耗随机流。
- `eligible_cards(catalog, cards, round, previous)` 接收刷新后按等级、原生 ID 排序的活跃卡名列表。上一普通轮的牌面以 `(category, level)` 元组列表表示，只取紧邻的上一轮。单位轮或无牌轮后传空列表。函数返回可抽卡名列表，未知、重复、非活跃项均拒绝。返回顺序不改变抽牌顺序，资格随原池交换中的卡牌移动。此函数无写权限和随机流。
- `on_choose(catalog, pool, card)` 在选取普通卡时执行，返回 `None`。双方可选同一张已发牌。退款与单位卡跳过此函数。

写入钩子通过 `pool.cards()` 获取本次调用开始时的有序快照，`pool.contains(card)` 查询实时成员。幂等的 `pool.add(card)` 和 `pool.remove(card)` 返回是否发生变化，仅真实变化写入有序日志。同组同时活跃多张卡或引用未知卡会失败。失败不发布本次卡池、日志及随机流。断点恢复沿用发牌后的随机状态和牌面，不重跑已完成的刷新。

### 数值量化与向零截断契约

`rules/` 中所有非整数数值一律以可读十进制数声明，编译期按以下确定性规则量化：

1. **通用 Q32.32 规则字段**（`world.yaml`、`effects[]`、战术/装置/防御建筑数值）：一律按 **IEEE-754 `f64` 乘以 `2^32` 后向零截断**（`trunc(v * 2^32) as i64`）转为原生 Q32.32 定点整数。拒绝 `NaN`、无穷大与越界值。
2. **内联技能字段（`skill_slots.<slot>.skill`）**：沿用 [`skills.md`](skills.md#十进制字段量化矩阵) 规定的类型化量化矩阵（`1 mm` 空间格、`0.0005 s` 时间格、`0.001°` 射角与转速格、`1°` 炮口射界角、`trunc` 增益/扫射/地形/门控产兵参数、`round` 主槽比例与通用逐击倍率，以及精确 `f64` 激光递增倍率）。
3. **地图晶体坐标（`rules/maps/<map>.yaml`）**：直接存储向下取整后的整米整数，编译为 `x << 32` / `z << 32`。

### 兼容映射表（`compat/`）与零 ID 确定性合成

`compat/` 目录完全可选。

- **未提供 `compat/native_ids.yaml`（推荐用于全部原创与参考包）**：编译器对每个实体命名空间（`units`、`structures`、`contraptions`、`buffs`、`technologies`、`variants`、`equipments`、`perks`、`tactics`、`facility_actions`、`facility_upgrades`、`maps`、`starters`、`unit_cards`、`unit_round_pools`）按规范 `slug` 字典升序确定性分配正整数 ID（其中卡片/特长/改型/起始编组/装备/战场技能/单位卡共享互不冲突的合成空间，产兵科技、产兵改型、产兵装备与 `gate_production` 槽位的产兵源 ID 亦自动去重防冲突），确保任意无 `compat/` 的规则包均拥有跨平台完全一致的运行时标识与排序。
- **提供 `compat/native_ids.yaml`（用于与历史录制/回放格式保持字节级兼容的规则包）**：按命名空间显式覆写对应 `slug -> integer` 映射（含 `variants.<unit>.<variant>`、`perks.<slug>`、`structures.{towers,fortifications}`、`buffs`、`skill_production_sources`、`facility_upgrade_officers`、`opening_groups.{variant_groups,structure_groups}` [其中 `variant_groups` 按所属单位 `slug` 绑定原生互斥组编号并保留历史编号空洞，未固定单位按字典序在最大固定编号之后确定性合成] 及可选 `legacy.{level_four_powers_extra,recovery_powers_extra}` 历史兼容项；所有固定 ID 须为正整数且共享空间内互不重复），使 MCFR 内容哈希、回放编解码与发牌随机流与既有基线 100% 一致。
- **`compat/aliases.yaml`**：声明历史 `slug` 重命名映射（键采用分类名：`units`、`technologies`、`variants`、`equipments`、`perks`、`tactics`、`structures`、`contraptions`、`facility_upgrades`、`facility_actions`、`starters`），供 `mechcore migrate` 迁移旧文档。

---

## 视觉与本地化资产清单（`assets/`）

`assets/` 为宿主客户端提供本地化文本、二进制/静态文件索引与可选视觉配置。`mechcore-modpack` 只负责**薄容器级契约**：校验清单顶层 Schema 版本、跨叠层执行 RFC 7396 合并、将每个相对路径重定基（rebase）至其声明源包（`AssetRef { pack_id, path }`）、强制路径防逃逸与存在性校验，以及统一从目录包或 `.zip` 归档读取声明文件字节。具体的渲染管线、VFX 预设、骨骼绑定与 HUD 排版协议由客户端宿主演进。

### 清单文件 `assets/manifest.yaml`

顶层采用严格校验（`deny_unknown_fields`）。基础包与每个声明 `assets_manifest` 的叠层包均须显式声明 `schema_version: 1`；`i18n` 与 `files` 中的相对资源路径一律**相对于该清单文件所在目录**解析，使用正斜杠，禁止绝对路径或 `..` 逃逸，单文件读取上限 `64 MiB`（`MAX_ASSET_FILE_BYTES`）；叠层中允许以 `null` 整体清空 `i18n`、`files` 或 `visuals`：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 必填 | 资产清单 Schema 版本，当前固定为 `1`。 |
| `i18n` | `Map<locale, rel_path>` | 可选 | 语言标签（如 `"en"`、`"zh"`）到相对本地化受限 YAML 文件路径（须以 `.yaml` 结尾）的映射。 |
| `files` | `Map<logical_key, rel_path>` | 可选 | 通用逻辑键到相对文件路径的注册表，合并时自动重定基为 `{ pack_id, path }` 并作为文件读取白名单。 |
| `visuals` | `JsonObject` | 可选 | 客户端自解释的视觉/特效配置对象，按 RFC 7396 跨叠层递归合并。 |

### 本地化文件 `assets/i18n/<locale>.yaml`

`rules/` 中不包含任何展示文案；全部多语言名称与描述集中存放于 `assets/i18n/<locale>.yaml`，按分类键组织（`units`、`technologies`、`variants`、`equipments`、`perks`、`tactics`、`facility_actions`、`facility_upgrades`、`structures`、`contraptions`、`maps`），跨叠层按 RFC 7396 合并后原样暴露给宿主。

---

## 叠层合并语义（Overlay）

引擎支持在 1 个基础包之上按顺序叠加 `0..N` 个叠层包：

1. **前置清单校验**：先校验基础包必须为 `kind: "pack"`，再**在读取或合并任何叠层规则前**逐一校验全部叠层包的 `pack.yaml`——每个叠层包必须为 `kind: "overlay"`、若声明 `extends` 则须与基础包 `id` 完全相等、整条叠层栈中 `id` 互不重复，且叠层包不得为空（须声明 `rules_dir`/`rules_file`/`compat_dir`/`assets_manifest` 之一，或提供隐式 `rules/`、`modes/` 或 `compat/` 目录）。
2. **规则树合并（JSON Merge Patch，RFC 7396）**：
   - 将基础包 `rules/` 装配为规范逻辑规则对象（按实体/目录路径归并）后，按传入顺序逐个对每个携带规则数据的叠层包执行递归合并（纯资产叠层包跳过此步）；
   - **根版本保护**：禁止叠层规则补丁覆盖或删除（设为 `null`）根对象 `schema_version`，否则立即 fail-closed 拒绝；
   - `behaviors.<slug>` 按模板整体替换，不保留被替换模板的参数、状态和迁移。目录和 ZIP 仅接受平铺的 `.fsm` 源文件，叠层文件内容可为单独的 `delete`。规范 JSON 叠层使用 `null` 删除。指纹基于编译后的完整规则树，忽略源码注释与排版。
   - 其他同为对象时按键递归合并，补丁值为显式 `null` 表示删除目标键（支持单单位、单技能槽、单科技或可选字段移除；叠层实体目录下的单文件允许内容为单独 `null` 作为墓碑删除）；
   - 补丁为数组或标量时整体替换目标值；
   - 若叠层包提供 `compat/native_ids.yaml` 或 `compat/aliases.yaml`，同样按 RFC 7396 合并后再执行编译。
3. **资产与本地化清单合并**：按基础包 → 叠层包顺序对 `assets/manifest.yaml` 与同 `locale` 的 `i18n` 执行 RFC 7396 合并，所有相对资源路径重定基至其声明源包 `(pack_id, normalized_rel_path)` 并校验存在性（目录与 `.zip` 归档均生效）与防逃逸安全。
4. **最终校验与编译**：全部叠层合并完毕后执行严格 Schema 反序列化、跨表 slug 引用完整性检查与量化编译；任一非法字段、悬空引用、无效数值或不支持的能力均立即 fail-closed 拒绝。

---

## 内容指纹与版本匹配

- **内容指纹（`fingerprint`）**：将完成叠层合并后的规范规则树与 `compat/native_ids.yaml`（若存在）按字典键序确定性序列化为 JSON 字节，计算 32 字节 `blake3` 摘要并编码为 64 位小写十六进制字符串。纯资产叠层、`compat/aliases.yaml`、YAML 注释、排版空白以及 `.zip` 归档条目顺序均不影响指纹。
- **文档构建匹配**：`layout`、`fight`、`state`、`match` 与 MCFR 中的 `game_build` / `build` 字段与当前加载包的 `compat_build`（缺省为 `version`）匹配；未声明构建标识的文档默认归属当前已加载包的 `compat_build`。

---

## 规范形式

- 所有受限 YAML 源文件采用 UTF-8 无 BOM 编码、2 空格缩进与 `\n` 行尾；
- 实体目录中的文件名必须等于实体规范 `slug` 加小写 `.yaml` 后缀，且满足 `^[a-z][a-z0-9_]{0,63}$`（禁止保留字 `true`、`false`、`null`）；
- 对象键按语义或字典序稳定输出，短数字数组与扁平小表项可采用紧凑单行 flow 排布；
- 所有路径字段一律使用正斜杠相对路径，禁止绝对路径与 `..` 父目录逃逸。

---

## 排除字段

- **运行时状态与用户偏好**：不含随机种子、对局存档、玩家偏好、UI 布局或本地缓存路径；
- **反编译产物与机器路径**：不得引用外部构建源码路径、资产内部编号路径或宿主绝对路径；
- **`rules/` 中的数字实体 ID 与本地化文案**：`rules/` 禁止声明实体数字 ID、`localization` 或展示用 `name` 字段；
- **`rules/` 中的原始 Q32.32 整数**：禁止在 `rules/` 中直接写入 `2^32` 缩放后的原始定点大整数；
- **非确定性脚本代码**：`rules/` 仅承载静态声明数据，`assets/` 仅承载静态引用与声明式配置，均不包含可执行代码；
- **`assets/` 中的战斗数值**：`assets/manifest.yaml` 不得重复声明生命值、伤害、射程、费用或碰撞半径等规则真值。

---

## 待决问题

1. **文档头显式包引用字段**：新建原创规则包文档是否引入 `pack: "<id>@<version>"`（或 `pack_fingerprint`）与现有 `game_build` / `build` 并行，抑或继续由 `compat_build` 承载？
