# 规则包规范（ModPack）

## 范围

规则包（`ModPack`）是 `mechcore` 引擎在运行时加载的完整数据单元，封装一场对局与战斗仿真所需的全部静态配置（单位、科技、装备、军官、指挥官技能、建筑、装置、地图、能量塔、蓝图、经济与增援表）、可选跨版本迁移清单，以及可选前端可视化资产清单。

引入 `ModPack` 的核心边界：

- **引擎与游戏数据解耦**：核心引擎 crate（`mechcore-document`、`mechcore-simulation`、`mechcore-mcfr`、`mechcore-engine`）不内嵌任何具体游戏的数据或版本号，也不读取仓库级版本文件；一切规则数据通过运行时加载的 `ModPack` 注入。
- **确定性与可复现性**：相同的基础包与叠层包序列编译出完全一致的 `CompiledCatalog` 与 `blake3` 内容指纹（`fingerprint`），支撑回放校验、跨端联机与多包并存对比。
- **关注点分离**：战斗仿真层只读取 `data/`（与可选 `compat/`），完全忽略 `assets/`；前端/工作台可选消费 `assets/` 渲染图标、立绘与 3D 模型。
- **行为扩展预留**：本规范仅定义包容器、清单、数据分片、叠层合并语义与扩展声明位；自定义声明式状态机（`behaviors`）的指令集与运行时执行契约由后续仿真契约单独定义。

与本格式族其余文档的分工：

- [`layout.md`](layout.md)、[`state.md`](state.md)、[`match.md`](match.md)、[`fight.md`](fight.md)、[`action.md`](action.md)：定义消费 `ModPack` 实体名称与规则的对局/战斗文档格式；
- [`unit-rules.md`](../simulation/unit-rules.md)：定义 `data/units.json` 中单单位静态战斗字段的详细语义；
- [`migrate.md`](../mechcore/migrate.md)：定义 `compat/aliases.json` 与 `compat/retired.json` 驱动的历史文档迁移规则。

---

## 目录布局与分发形态

一个完整的 `ModPack` 支持两种等价载体：

1. **目录形态**（开发、本地加载与版本控制默认形态）；
2. **单 JSON 形态**（`BuildCatalog` 合并文本，或含清单与数据载荷的内存包，用于 WebAssembly、测试与 RPC 传输）。

目录形态约定如下：

```text
<pack_dir>/
├── pack.json               # 必填：规则包清单（Manifest）
├── data/                   # 必填（完整包）或部分子集（叠层包）：静态数据分片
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
└── assets/                 # 可选：前端可视化资产（引擎仿真层忽略）
    └── manifest.json
```

当包仅通过单一合并 JSON 提供数据时，可在 `pack.json` 中使用 `data_file` 指向该单文件，替代 `data_dir` 的 8 分片布局；`data_dir` 与 `data_file` 互斥，未显式声明时默认读取 `data/` 目录。

---

## 完整字段形态

### 清单文件 `pack.json`

`pack.json` 采用严格校验（`deny_unknown_fields`），未知字段一律拒绝：

| 字段 | 类型 | 要求 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | `u32` | 必填 | 清单与数据目录 Schema 版本，当前固定为 `1`；不支持的版本直接拒绝。 |
| `kind` | 字符串 | 可选 | 取值 `"pack"`（默认，完整基础包）或 `"overlay"`（叠层修改包）。 |
| `id` | 字符串 | 必填 | 规则包规范标识，仅允许小写字母、数字、`-` 与 `_`（如 `reference`、`standard_1v1`、`balance_v2`）。 |
| `version` | 字符串 | 必填 | 非空版本标识字符串（如 `1.0.0` 或对齐游戏版本）。 |
| `name` | 映射 | 可选 | 多语言展示名（`en` / `zh` 键值映射）。 |
| `description` | 字符串 | 可选 | 规则包简述。 |
| `compat_build` | 字符串 | 可选 | 与对局/回放文档 `game_build` 字段对齐的兼容构建标识；省略时回退为 `version`。 |
| `extends` | 字符串 | 可选 | 仅用于 `kind: "overlay"`：声明目标基础包 `id`（加载器校验与实际基础包 `id` 一致；省略表示可叠加于任意基础包）。 |
| `data_dir` | 字符串 | 可选 | 相对包根目录的数据分片目录路径，默认 `"data"`；不得包含 `..` 或绝对路径。与 `data_file` 互斥。 |
| `data_file` | 字符串 | 可选 | 相对包根目录的单文件完整目录 JSON 路径；不得包含 `..` 或绝对路径。与 `data_dir` 互斥。 |
| `compat_dir` | 字符串 | 可选 | 相对包根目录的兼容清单目录路径（若存在则读取其中可选的 `aliases.json` 与 `retired.json`）。 |
| `assets_manifest` | 字符串 | 可选 | 相对包根目录的前端资产清单路径；纯仿真内核忽略该路径内容。 |
| `capabilities` | 字符串数组 | 可选 | 声明本包依赖的引擎能力集（默认 `["builtin_v1"]`）。出现当前引擎不支持的能力名时在加载阶段严格拒绝（fail-closed）。 |
| `behaviors` | 字符串 | 可选 | **预留扩展位**：相对包根目录的声明式自定义状态机目录/文件路径。在行为状态机运行时契约落地前，若声明非空 `behaviors` 且未获当前引擎能力集支持，加载器必须显式拒绝。 |

完整基础包 `pack.json` 示例：

```json
{
  "schema_version": 1,
  "kind": "pack",
  "id": "reference",
  "version": "1.0.0",
  "name": { "en": "Reference Pack", "zh": "参考规则包" },
  "data_dir": "data",
  "capabilities": ["builtin_v1"]
}
```

叠层包 `pack.json` 示例：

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

### 数据分片与兼容清单

- **基础包（`kind: "pack"`）**：在 `data_dir` 模式下必须完整提供全部 8 个标准分片（`meta.json`、`units.json`、`technologies.json`、`maps.json`、`commander_skills.json`、`equipments.json`、`officers.json`、`reinforcements.json`），各分片顶层键不得重复，且 `meta.json` 的 `schema_version` 须等于 `1`、`build` 须与清单 `compat_build`（缺省为 `version`）一致。
- **叠层包（`kind: "overlay"`）**：在 `data_dir` 模式下只需放置被修改的分片（可仅包含 1 个文件，如 `data/units.json`），分片内也只需列出被修改或新增的实体键与字段；`data_file` 模式下提供任意子集 JSON 对象。
- **`compat/`**：若配置了 `compat_dir`（或未配置但包根目录存在 `compat/`），其中 `aliases.json` 与 `retired.json` 均为可选文件，缺省视为空表；加载完整包时 `retired.json` 按现有规则合入实体表而不进入活跃 1v1 发牌池。

---

## 叠层合并语义（Overlay）

引擎支持在 1 个基础包之上按顺序叠加 `0..N` 个叠层包（如 CLI `--pack <base> --overlay <mod1> --overlay <mod2>`）：

1. **基础校验**：基础包必须为 `kind: "pack"`，每个叠层包必须为 `kind: "overlay"`；若叠层包声明了 `extends`，须与基础包的 `id` 完全相等。
2. **JSON Merge Patch（RFC 7396）合并**：
   - 将基础包数据装配为单一 JSON 对象后，按传入顺序逐个对每个叠层包的数据对象执行递归合并；
   - 当补丁与目标同为 JSON 对象时，按键递归合并：补丁值为 `null` 表示删除目标中的该键（支持实体级移除或可选字段清除）；
   - 当补丁为数组或标量（数字、字符串、布尔）时，**整体替换**目标对应值，避免数组位置歧义；
   - 若叠层包自身提供 `compat/aliases.json` 或 `compat/retired.json`，同样按上述规则合并到对应兼容清单后再执行最终合入。
3. **最终校验与编译**：全部叠层合并完毕后，再按 `BuildCatalog` 严格 Schema 反序列化并编译为 `CompiledCatalog` 与 `SimulationCatalog`。若任一叠层引入非法字段、类型不匹配、悬空引用或不支持的能力，整次加载立即报错拒绝。

---

## 内容指纹与版本匹配

- **内容指纹（`fingerprint`）**：对完成叠层合并与退役卡合入后的规范 `BuildCatalog` 执行确定性 JSON 序列化（所有映射采用 `BTreeMap` 字典序键排列），计算 32 字节 `blake3` 摘要并编码为 64 位小写十六进制字符串。同一份基础包加相同叠层序列在任何平台得到完全相同的 `fingerprint`。
- **文档构建匹配**：`layout`、`fight`、`state`、`match` 与 MCFR 中的 `game_build` 字段与当前加载包的 `compat_build`（缺省为 `version`）进行匹配；未声明 `game_build` 的文档默认归属当前已加载包的 `compat_build`。

---

## 规范形式

- 所有 JSON 文件采用 UTF-8 无 BOM 编码与 `\n` 行尾；
- 顶层键与实体映射键按字典升序稳定输出，小叶子对象/数组可紧凑单行排布（与工具链 `format_compact_leaf_json` 一致）；
- 所有路径字段（`data_dir`、`data_file`、`compat_dir`、`assets_manifest`、`behaviors`）一律使用正斜杠相对路径，禁止绝对路径与 `..` 父目录逃逸。

---

## 排除字段

- **运行时状态与用户偏好**：不含随机种子、对局存档、玩家偏好、UI 布局或本地缓存路径；
- **反编译产物与机器路径**：不得引用 `work/`、资产 `path_id` 或宿主绝对路径；
- **非确定性脚本代码**：`data/` 分片仅承载静态声明数据，不包含可执行二进制或非确定性宿主调用。

---

## 待决问题

1. **文档头 `pack` 显式引用字段**：未来新创作的 Mod 文档是否应新增 `pack: "<id>@<version>"`（或 `pack_fingerprint`）替代历史 `game_build` 字段，还是继续复用同一构建版本槽位，待阶段 1.3 文档规范统一时拍板。
2. **声明式状态机（`behaviors`）格式**：`behaviors` 指向的 JSON IR 语法、定点寄存器模型与事件/动作原语清单，待阶段 1.2 完成核心原语抽离后在独立仿真契约中冻结。
3. **单文件归档（`.zip` / `.mpack`）分发**：目录与单 JSON 载体已满足本地、CI 与 WASM 需求；是否需要额外的压缩单文件归档分发形态，视后续桌面端与社区 Mod 分享需求再定。
