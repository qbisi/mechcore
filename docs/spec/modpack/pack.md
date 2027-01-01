# 规则包规范（ModPack v3）

## 范围

规则包（`ModPack`）是 `mechcore` 引擎在运行时加载的完整数据单元，封装一场对局与战斗仿真所需的全部静态规则配置（世界常量、单位、建筑、装置、战术项、地图与对局模式）、可选跨版本兼容映射（`compat/`），以及可选前端视觉与本地化资产清单（`assets/`）。

引入 `ModPack` v3 的核心边界：

- **引擎与游戏数据解耦**：核心引擎 crate（`mechcore-modpack`、`mechcore-document`、`mechcore-simulation`、`mechcore-mcfr`、`mechcore-engine`）不内嵌任何具体游戏的数据或版本号；一切规则数据通过运行时加载的 `ModPack` 注入。
- **规则纯净性（零数字 ID、零本地化文案、全十进制）**：`rules/` 目录下的全部实体与跨表引用均使用规范蛇形标识（`slug`），不包含数字实体 ID、自然语言展示文案或原始 Q32.32 定点大整数。未提供 `compat/native_ids.yaml` 的规则包由编译器按各命名空间字典序确定性合成致密数字序号（`1..=N`），使原创与第三方规则包零负担运行。
- **单环境依赖图与无歧义组合**：每个包根目录仅维护一份 4 字段 `pack.yaml`（`schema_version: 3`），声明直接依赖（仅允许 `github:owner/repo[/branch][#subdir]`）。CLI 维护唯一用户环境 `<pack_home>` 与用户侧锁 `packs.lock`（v2），按入口包的传递依赖闭包组合规则与资产；同一命名空间内重复声明直接冲突拒绝，不依赖拓扑顺序决定覆写优先级。
- **确定性与可复现性**：相同的依赖闭包编译出完全一致的 `CompiledRules` 与 `blake3` 内容指纹（`fingerprint`），支撑回放校验、跨端联机与多模式隔离运行。
- **规则与表现分离（统一载体、独立校验）**：
  - `mechcore-modpack` 负责 `rules/`、`compat/` 与 `assets/`（清单结构校验、源包路径重定基与闭包内无歧义组合）的静态解析；
  - `mechcore-simulation` 与 `mechcore-mcfr` 只读取编译后的规则目录，完全忽略 `assets/`；`assets/` 的任何变更均**不影响** `fingerprint`；
  - 支持完整包、纯模式/单位扩展包以及仅被入口闭包引用时参与装配的纯资产包。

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

一个完整的 `ModPack` v3 支持三种等价载体：

1. **目录形态**（开发、本地加载、已安装快照与版本控制默认形态）；
2. **单文件归档形态（`.zip`）**（GitHub 传输、CLI 安装、临时 `--pack` 入口与浏览器内存加载形态，标准 ZIP 归档）；
3. **单 JSON 形态**（`PackRules` v2 合并规则 JSON，或含清单、规则与可选资产清单载荷的内存包，用于 WebAssembly、测试与 RPC 传输）。

目录形态采用固定路径发现（作者源文件统一采用受限 YAML 1.2 `.yaml` 与行为模板 `.fsm`，禁止混留或回退读取遗留 `.json` 源文件）：

```text
<pack_dir>/
├── pack.yaml                         # 必填：规则包清单（Manifest，schema_version: 3）
├── rules/                            # 可选：世界常量与规则实体（闭包内须至少提供完整世界）
│   ├── world.yaml                    # 全局仿真常量（7 项世界标量，闭包内至多一包声明）
│   ├── entities/
│   │   ├── units/                    # 每单位单文件（含内联 skill_slots 与 technologies）
│   │   │   └── <unit>.yaml
│   │   ├── structures/               # 基地能量塔（tower）与可部署防御建筑（fortification）
│   │   │   ├── templates/<tpl>.yaml  # 可选：单层建筑模板（如 standard_tower.yaml）
│   │   │   └── <structure>.yaml
│   │   ├── contraptions/<slug>.yaml
│   │   ├── equipments/<slug>.yaml
│   │   ├── perks/<slug>.yaml
│   │   └── tactics/<slug>.yaml
│   ├── behaviors/                    # 可选：编译期类型化状态机模板（规范树参与规则指纹）
│   │   └── <template>.fsm            # skill 或 movement 状态机源文件
│   └── maps/                         # 物理地图及可选单层模板
│       ├── templates/<tpl>.yaml      # 可选：单层地图模板（如 standard_1v1.yaml）
│       └── <map>.yaml
├── modes/                            # 可选：对局模式入口（默认模式为 modes/standard/mode.star）
│   └── <mode>/
│       ├── mode.star                 # Starlark 唯一入口
│       └── <slug>.star               # 可选，同模式辅助模块
├── compat/                           # 可选（原创包与参考包完全省略）
│   ├── native_ids.yaml               # 可选：原生数字 ID 与回放/编排兼容映射表
│   └── aliases.yaml                  # 可选：历史实体 slug 重命名映射表
└── assets/                           # 可选：前端视觉与本地化资产（仿真内核与指纹忽略）
    ├── manifest.yaml                 # 固定发现的视觉/动作/VFX/文件语义绑定清单
    ├── i18n/                         # 多语言展示名称与效果说明
    │   ├── en.yaml
    │   └── zh.yaml
    ├── models/                       # 可选：3D 模型或网格资源
    └── icons/                        # 可选：单位立绘、科技与技能图标
```

清单不再支持路径开关（移除 `rules_dir`、`rules_file`、`compat_dir`、`assets_manifest`），所有目录按固定约定自动发现；嵌入式宿主仍可通过内存 API（`ModPack::from_json_with_compat`）加载合并后的 `PackRules` v2 JSON。

### 单文件归档形态（`.zip`）

使用标准 ZIP。包根目录须包含 `pack.yaml`，禁止遗留 `pack.json`。目录、磁盘 ZIP 与内存 ZIP 共用同一套 YAML、FSM 解析与路径校验逻辑。

- 磁盘路径用 `repo.zip#packs/example`，内存加载用 `ZipSource { bytes, subdir }`。依赖闭包中的每个包均可独立指定目录或 ZIP 子目录。
- 先按 ZIP 根目录解析。目标下没有清单且所有条目共享唯一顶层目录时，再去掉这一层（例如 GitHub 的 `mechcore-master/`）解析。省略选择器时同样适用，不递归搜索清单。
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
6. **显式空值与禁止隐式缺值**：仅小写裸 `null` 解析为空值（用于可选空字段）；`~` 与 `Null` 保持文本；缺值（如 `a:`、`a: # comment`、`{a: }`）及空序列项（`-` 后无值）一律拒绝。
7. **有限数值边界**：非有限数值拼写（如 `.nan`、`.inf`、`+.inf`、`-.inf`、`NaN`、`Inf` 等）及超出范围的数字字面量直接报错，不回退为字符串或近似值。
8. **同构解析**：同一份受限 YAML 文本在任意包中始终生成完全一致的数据树，不依赖目标字段 Schema。
9. **规范 `slug` 保留字**：所有规范实体/模式/行为/槽位/增益/地图/场景等 `slug`（含文件名主干、嵌套定义与引用）满足 `^[a-z][a-z0-9_]{0,63}$` 且禁止使用保留字 `true`、`false`、`null`（普通展示文案与外部复合标识符不受此限制）。

> 工具自维护的本地锁文件（`<pack_home>/packs.lock`）以及内存/RPC JSON 协议继续使用 JSON。

---

## 用户环境与依赖锁（`<pack_home>`）

CLI 在唯一用户环境中平铺管理已安装包及其依赖图，核心仿真库（`mechcore-modpack`、`mechcore-engine`）本身保持 100% 离线零网络依赖：

### 目录布局与路径优先级

用户环境根目录 `<pack_home>` 按以下顺序解析：

1. 环境变量 `MECHCORE_PACK_HOME`（若设置且非空）；
2. `$XDG_DATA_HOME/mechcore`（若设置且非空）；
3. 用户主目录下的 `~/.local/share/mechcore`（Windows 为 `%LOCALAPPDATA%\mechcore`）。

目录结构如下：

```text
<pack_home>/
├── packs.lock                     # 唯一持久化管理清单（JSON v2：roots + sources）
└── packs/
    ├── base-pack/                 # pack.yaml 直接位于 packs/<id>/ 下
    ├── community-units/
    └── survival/
```

- 根包和传递包、远程和本地包一律平铺至 `packs/<id>/`，目录名与 `pack.yaml` 中的 `id` 严格一致。安装集合由 `roots` 的可达闭包唯一决定，不扫描孤立目录自动激活。
- GitHub ZIP 仅用于传输，同一事务按 Source 与 `rev` 复用下载并提取所需子目录，事务结束清理临时 ZIP，不保留永久归档缓存或内容寻址 Store。
- 多目录变更使用独立环境互斥锁（`.environment.guard`）与同文件系统事务暂存目录（`.transaction/`）执行崩溃安全发布与启动期恢复，确保所有读者仅看到完整旧环境或完整新环境。
- 旧版路径下的 `packs/packs.lock`、多版本目录或 v1 `inputs` 锁会被检测并明确报错拒绝，保留原有文件不自动覆盖或迁移。

### `packs.lock`（版本 2）

```json
{
  "version": 2,
  "roots": {
    "base-pack": "github:org/core#packs/base",
    "survival": "local:survival"
  },
  "sources": {
    "github:org/core": { "rev": "<40 hex>", "sha256": "<64 hex>" },
    "github:alice/community-units": { "rev": "<40 hex>", "sha256": "<64 hex>" }
  }
}
```

- **`roots`**：保存用户显式安装意图。远程根保存规范 `github:owner/repo[/branch][#subdir]` 引用；本地快照根保存内部标记 `local:<id>`（不记录原始开发路径、虚构 rev 或本地内容哈希）。
- **`sources`**：仅保存可达远程 Source（去掉 `#subdir` 的 `github:owner/repo[/branch]`）的完整提交 `rev` 与对应归档 `sha256`。省略分支与显式 `/master` 属于两个独立 Source。同一 Source 下新增子目录时沿用已锁 `rev` 下载并校验 `sha256`，不查询 HEAD；归档字节变化显式报错。
- **缺锁 / 空锁 / 坏锁区分**：全新环境（缺锁且无残留目录）首次执行需要规则包的命令时自动初始化 [default-profile](../../../crates/mechcore/default-profile) 指定的默认根包；合法空锁（`roots: {}`）保持空不自动恢复；坏锁、缺锁但已有安装目录、缺失包目录或 ID 不匹配均显式拒绝。

---

## 完整字段形态

### 清单文件 `pack.yaml`

`pack.yaml` 采用严格校验（`deny_unknown_fields`），**仅接受以下 4 个字段**，未知字段、遗留 v2 字段（如 `version`、`kind`、`extends`、`capabilities`、`rules_dir`、`rules_file`、`compat_dir`、`assets_manifest`）或遗留 `pack.json` 一律 fail-closed 拒绝：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 必填 | 清单 Schema 版本，固定为 `3`（与规则树 `PackRules.schema_version = 2` 独立解耦）。 |
| `id` | 字符串 | 必填 | 全局唯一规则包标识，非空且仅允许小写 ASCII 字母、数字、`-` 与 `_`（`[a-z0-9_-]+`，如 `reference`、`survival`）。 |
| `compat_build` | 字符串 | 可选 | 原生游戏兼容构建标识（指定时不得为空字符串）。扩展包可省略以从依赖继承；闭包内多个不同的有效 `compat_build` 冲突拒绝；禁止用 Git rev、包 ID 或虚构版本填充。 |
| `dependencies` | `Map<id, ref>` | 可选 | 直接依赖映射（缺省等价于空映射）。键必须与目标包清单的 `id` 完全一致；**值仅接受 `github:owner/repo[/branch][#subdir]`**，拒绝裸 ID、相对/绝对路径、`path:`、`local:`、本地 ZIP、`file://` 与任意 HTTP(S) 直链（本地多包联调使用 CLI `--override-input`）。 |

#### 清单与规则树 `schema_version` 独立解耦

- `pack.yaml` 使用 `schema_version: 3`，静态规则树 `PackRules`（及 `rules` RPC 与内存 JSON）继续使用 `schema_version: 2`，二者独立演进，仅升级清单不改动规则指纹。
- 通过 `PackRules::from_json` 或无清单内存加载读取合并规则 JSON 时，顶层**必须**显式声明 `"schema_version": 2`；缺少或不支持的版本一律 fail-closed 拒绝。

基础包与扩展包 `pack.yaml` 示例：

```yaml
schema_version: 3
id: reference
compat_build: "1.0.0"
```

```yaml
schema_version: 3
id: survival
dependencies:
  base-pack: github:org/core#packs/base
  community-units: github:alice/community-units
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

1. 收集依赖闭包内各包的模板与实体文件（同类别内模板名或实体名跨包重复时冲突拒绝）；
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
  - **模式入口唯一性**：依赖闭包中不同包不得声明同名模式入口 `modes/<mode>/`；模式入口按实际声明该目录的包注册一次，不重复注册继承入口。原版默认模式入口为 `modes/standard/mode.star`；需要模式且未显式指定 `--mode` 时固定选择 `standard`，不存在时提示可用模式并拒绝，不静默回退到其他模式。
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

`assets/` 为宿主客户端提供本地化文本、二进制/静态文件索引与可选视觉配置。`mechcore-modpack` 只负责**薄容器级契约**：固定发现各包的 `assets/manifest.yaml`、校验清单顶层 Schema 版本、在依赖闭包内按无歧义新增规则组合、将每个相对路径重定基（rebase）至其声明源包（`AssetRef { pack_id, path }`）、强制路径防逃逸与存在性校验，以及统一从目录包或 `.zip` 归档读取声明文件字节。具体的渲染管线、VFX 预设、骨骼绑定与 HUD 排版协议由客户端宿主演进。

### 清单文件 `assets/manifest.yaml`

顶层采用严格校验（`deny_unknown_fields`）。每个提供 `assets/manifest.yaml` 的包均须显式声明 `schema_version: 1`；`i18n` 与 `files` 中的相对资源路径一律**相对于该清单文件所在目录**解析，使用正斜杠，禁止绝对路径或 `..` 逃逸，单文件读取上限 `64 MiB`（`MAX_ASSET_FILE_BYTES`）；不允许使用 `null` 补丁删除其他包的资产条目：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 必填 | 资产清单 Schema 版本，当前固定为 `1`。 |
| `i18n` | `Map<locale, rel_path>` | 可选 | 语言标签（如 `"en"`、`"zh"`）到相对本地化受限 YAML 文件路径（须以 `.yaml` 结尾）的映射。 |
| `files` | `Map<logical_key, rel_path>` | 可选 | 通用逻辑键到相对文件路径的注册表，组合时自动重定基为 `{ pack_id, path }` 并作为文件读取白名单；跨包重复键拒绝。 |
| `visuals` | `JsonObject` | 可选 | 客户端自解释的视觉/特效配置对象，跨包按叶键互不重叠递归组合（冲突键拒绝）。 |

### 本地化文件 `assets/i18n/<locale>.yaml`

`rules/` 中不包含任何展示文案；全部多语言名称与描述集中存放于 `assets/i18n/<locale>.yaml`，按分类键组织（`units`、`technologies`、`variants`、`equipments`、`perks`、`tactics`、`facility_actions`、`facility_upgrades`、`structures`、`contraptions`、`maps`），跨包按叶键互不重叠组合后原样暴露给宿主。

---

## 依赖闭包与无歧义组合

`mechcore-modpack` 的 `PackageGraph` 按稳定顺序遍历根包与 `dependencies`，校验全图一致性，并按「依赖在前」拓扑序构造每个入口包的传递依赖闭包（`ModPack::load_closure` / `ModPack::load_zip_closure`）：

1. **图一致性校验**：
   - 依赖键必须与目标包清单中的 `id` 严格一致；
   - 同一 `id` 不得指向不同的仓库、渠道、子目录或本地/远程冲突来源（内容相同也不抵消冲突）；相同引用经多条菱形边只解析与装配一次；
   - 检测自环与多节点环并报告完整依赖链；限制图规模防止不可信输入无界递归；
   - 不同包不得声明同名模式入口 `modes/<slug>/`；
   - 闭包内至多声明一种有效 `compat_build`（不同非空值冲突拒绝；省略时从依赖继承）。
2. **规则与兼容表无歧义组合**：
   - 闭包内至多一包提供 `rules/world.yaml`（且最终规则闭包必须包含完整 `world.yaml`）；
   - `units`、`structures`、`contraptions`、`equipments`、`perks`、`tactics`、`behaviors`、`maps`、模板、模式以及 `compat/native_ids.yaml` 与 `compat/aliases.yaml` 条目按各自命名空间检测重复，任何重复键均附带冲突包 ID 与路径 fail-closed 拒绝；
   - 共享依赖只装配一次，不以拓扑顺序作为覆盖优先级，不支持墓碑删除（`delete`/`null` 补丁）或跨包覆盖原版实体。
3. **资产闭包组合**：仅当入口包的传递依赖闭包引用到某包（含纯资产包）时，其 `assets/manifest.yaml` 才参与组合；`files`、`i18n` 与 `visuals` 按叶键无歧义组合并保留各自 `AssetRef { pack_id, path }`。
4. **最终校验与编译**：闭包收集完毕后执行严格 Schema 反序列化、跨表 slug 引用完整性检查与量化编译；任一非法字段、悬空引用或无效数值均立即 fail-closed 拒绝。

---

## 内容指纹与版本匹配

- **内容指纹（`fingerprint`）**：将依赖闭包组合后的规范规则树与 `compat/native_ids.yaml`（若存在）按字典键序确定性序列化为 JSON 字节，计算 32 字节 `blake3` 摘要并编码为 64 位小写十六进制字符串。纯资产包、`compat/aliases.yaml`、YAML 注释、排版空白以及 `.zip` 归档条目顺序均不影响指纹；模式入口名变化会改变规则树中的 `modes` 键并反映在指纹中。
- **文档构建匹配**：`layout`、`fight`、`state`、`match` 与 MCFR 中的 `game_build` / `build` 字段与当前加载闭包的 `compat_build` 匹配；未声明构建标识的文档默认归属当前已加载闭包的 `compat_build`（若闭包未声明 `compat_build`，显式非空构建号拒绝，写出 MCFR 须要求有效 `compat_build`）。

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
