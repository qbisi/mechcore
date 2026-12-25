# Mechcore RPC 协议规范（RPC）

## 范围

本契约定义 `mechcore` 的无状态引擎 RPC 服务接口与底层双向传输帧协议：

- `mechcore rpc` 命令行入口与并发工作池；
- 基于标准输入输出（stdio）JSON Lines 的双向 JSON-RPC 2.0 帧协议、流水线并发与批量请求规则；
- 不可变上下文 `context` 的三种形态（`state`、`ref`、`layout`）及单版本构建校验语义；
- 无状态引擎方法（`initialize`、`catalog`、`assets`、`convert`、`act`、`simulate`、`timeline`）与单请求取消通知（`$/cancel`）；
- 有限战斗模拟的停止谓词 `until` 与采集投影 `collect`；
- JSON-RPC 错误码与 `mechcore.error` 的统一映射。

与兄弟契约的分工：

- [`solve.md`](solve.md)：复用同一双向 JSON-RPC 2.0 传输层，定义面向单题求解的宿主-Bot 会话握手、纯 JSON 展开态 `problem` 格式与 `solve` 请求/响应契约；
- [`arena.md`](arena.md)：定义 `mechcore arena` 作为连续 `solve` 问题分发者的整场对局调度与裁决规则；
- [`state.md`](../document/state.md)、[`action.md`](../document/action.md)、[`layout.md`](../document/layout.md)、[`match.md`](../document/match.md) 与 [`fight.md`](../document/fight.md)：定义各文档形态、14 种决策转移、布局投影与战斗结算语义；
- [`cli.md`](cli.md)：定义文件级命令行操作（`verify`、`convert`、`diff`、`query`、`format`、`migrate`）、单题求解 `solve` 与连续对战 `arena` 命令。

明确不在本契约范围内的内容：

- **无对局会话与无回合提交**：`mechcore rpc` 不持有正在进行的对局草稿，不提供提交回合动作或推进对局文件的接口，也不会写入任何对局文件或 MCFR 录制文件；
- **战前初始化预览合并于模拟接口**：开战边界的单位初始化属性与首轮索敌/攻击关系预览通过 `simulate` 搭配 `until: {"tick": 0}` 与 `collect` 中的 `"preview"` 预设请求获取，不另设独立预览方法；
- **无候选动作枚举或跨回合推进方法**：`catalog` 导出当前加载 [`ModPack`](../document/pack.md) 的无损静态目录（由 `packs/<id>/data/` 装配而成的 `BuildCatalog` 同构，不含 `mechcore` 修订号 `rev`/`version`）；候选动作与依存费用枚举（`candidates`）及跨回合开局推进（`advance`）属于本契约待决项（见[待决问题](#待决问题)）。

---

## 命令行入口

```sh
mechcore --profile <target> rpc [--parallel <N>]
```

- `--profile <target>`（或环境变量 `MECHCORE_PROFILE`、或 `mechcore pack profile use` 激活的默认配置）：必填，指定服务端运行的 [ModPack](../document/pack.md) 配置（命名 profile、声明式 `.json`、数据包目录、`.mpack` 或已安装逻辑引用）。缺少配置返回 `usage` 错误并退出 `2`。
- `--parallel <N>`：可选正整数，限制服务端并发执行 `convert`、`act`、`simulate` 与 `timeline` 计算请求的最大工作线程数；省略时默认为当前进程可用的逻辑 CPU 核心数（无法获取时为 `1`）。传入 `0`、负数、非整数或多余参数均返回 `usage` 错误并退出 `2`。
- **标准流分工**：`stdin` 专用于接收 JSON-RPC 2.0 请求与通知，`stdout` 专用于写回 JSON-RPC 2.0 响应，诊断信息统一输出到 `stderr`。
- **生命周期**：进程启动后持续读取并处理 `stdin`，当 `stdin` 收到 EOF 且所有已接收的非取消请求处理完毕并刷出响应后以退出码 `0` 正常结束。

---

## 传输与并发帧协议

本协议采用 **JSON-RPC 2.0 over UTF-8 JSON Lines（JSONL）**，既用于独立运行的 `mechcore rpc` 服务，也用于 `mechcore solve` 与 `mechcore arena` 宿主和 Bot 子进程之间的全双工通信（双方在同一对 `stdin`/`stdout` 管道上互为对等端）。

### 1. 消息封装与帧边界

- 每条消息占单行 UTF-8 文本，以 `\n`（LF）结尾并立即刷新输出流；空行在读取端忽略。
- 所有请求、响应与通知均携带 `"jsonrpc": "2.0"`：
  - **Request（请求）**：`{"jsonrpc": "2.0", "id": <u64 | string>, "method": "<name>", "params"?: <object>}`；
  - **Response（响应）**：`{"jsonrpc": "2.0", "id": <u64 | string | null>, "result": <value>}` 或 `{"jsonrpc": "2.0", "id": <u64 | string | null>, "error": <JsonRpcError>}`；
  - **Notification（通知）**：不含 `id` 字段，接收方不返回任何响应。
- **请求 `id` 约束**：请求允许使用非负整数或字符串作为 `id`，禁止传入 `null`（`null` 仅出现在无法解析出有效请求 `id` 时的错误响应中）。同一作用域内尚未完成响应的并发请求 `id` 必须唯一；重复复用仍在途的 `id` 直接返回 `-32602`（`usage`）错误。

### 2. 流水线并发与批量请求（Batch）

- **流水线与乱序响应**：调用方可在等待前序响应前连续写入多条单行请求，或将多条请求组成非空 JSON 数组写入单行作为批量请求（Batch）。服务端的每条请求独立调度执行，**按完成顺序即时写出各自独立的单行 Response**（不按输入顺序串行阻塞，也不将批量响应拼回 JSON 数组），调用方通过 `id` 关联结果。
- **批量边界规则**：
  - 传入空数组 `[]` 返回一条 `id: null` 的 `-32600`（`usage`）错误响应；
  - 批量中的单条解析失败或规则拒绝仅向该条目对应的 `id` 返回错误响应，不影响同批其余兄弟请求独立执行。
- **计算线程池与非阻塞调度**：
  - `convert`、`act`、`simulate` 与 `timeline` 共享上限为 `--parallel`（或宿主下发的 `limits.parallel`）的阻塞计算槽位；超出上限的请求在服务端进入 FIFO 队列等待槽位释放；
  - `initialize`、`catalog`、`assets`、`$/cancel` 与协议校验在主异步事件循环中即时处理，不占用计算槽位；
  - 当正在执行 `simulate` 或 `timeline` 的工作线程因 `$/cancel` 或宿主超时被标记取消时，线程在下一逻辑帧边界协作式退出并返回取消错误，释放计算槽位。

---

## 不可变上下文（`context`）

所有基于局面的计算方法（`act`、`simulate`、`timeline`）均不依赖服务端隐式状态，必须通过 `params.context` 显式指明所依据的不可变状态或战斗盘面。`context` 为 JSON 对象，且必须在以下互斥形态中**恰好选择一种**（缺少或同时提供多种形态键均按 `-32602` `usage` 拒绝）：

| 形态 | 写法 | 适用方法 | 语义与约束 |
| --- | --- | --- | --- |
| 独立状态 | `{"state": <JSON object>}` | `act`、`simulate`、`timeline` | 独立 `kind: state` JSON 对象（**仅接受 JSON 对象，不接受 YAML 字符串**），同时覆盖 `round: 0` 与 `round >= 1`；兼容紧凑与展开形态的 `tech_loadout` 与 `reinforce_pool`（见 [state.md](../document/state.md#两种载体形态与两种回合时点)）。 |
| 不可变引用 | `{"ref": "<string>"}` | `act`、`simulate`、`timeline` | 指向服务端内存中已预解析的只读不可变状态句柄（例如宿主在 `solve` 中提供的 `problem.ref`）。语义上与内联传入对应 `state` JSON 对象完全等价；引用不存在或已失效时按 `refused` 拒绝。 |
| 战斗布局 | `{"layout": <JSON object>}` | `simulate`、`timeline` | 独立 `kind: layout` JSON 对象（**仅接受 JSON 对象，不接受 YAML 字符串**），跳过经济与部署合法性规则直接模拟孤立盘面；与 `actions` 互斥（传入 `actions` 返回 `-32602` `usage`）。`act` 不接受 `layout`（返回 `-32602` `usage`）。 |

原始 YAML 文档字符串（`match`、`state`、`layout` 或 `fight` 文本）不直接进入 `context`，统一通过 [`convert`](#convert请求) 导出为标准 JSON `state` 或 `layout` 对象，使 Bot 与上层工具无需依赖 YAML 解析库即可直接消费与构造 `context`。

**版本处理规则**：`state` 或 `layout` 声明 `build` 时（缺省取当前已加载数据包的 `game_build`），必须等于当前已加载数据包的 `game_build`；若声明了不同或空 `build`，直接按 `-32001`（`refused`）严格拒绝（历史版本文档须先经 [`migrate.md`](migrate.md) 迁移）。

---

## 方法定义

### `initialize`（请求）

建立协议握手并交换服务端版本与能力。独立 `mechcore rpc` 模式下可由客户端主动发起（在无状态模式下允许省略握手直接调用 `catalog`/`assets`/`convert`/`act`/`simulate`/`timeline`）；在 `solve` 与 `arena` 宿主模式下由宿主主动向 Bot 发起（详见 [solve.md](solve.md#会话握手initialize)）。

- **Params**（独立模式，可选对象）：
  ```json
  { "client": { "name": "eval-pipeline" } }
  ```
- **Result**：
  ```json
  {
    "protocol": "mechcore-rpc",
    "version": "<mechcore_version>",
    "game_build": "<pack.compat_build>",
    "pack": {
      "id": "<pack.id>",
      "version": "<pack.version>",
      "compat_build": "<pack.compat_build>",
      "fingerprint": "<blake3-hex>"
    },
    "parallel": 8,
    "capabilities": {
      "methods": ["catalog", "assets", "convert", "act", "simulate", "timeline"],
      "has_assets": false
    }
  }
  ```
  其中 `"assets"` 仅在独立 `mechcore rpc` 服务端开放，`"timeline"` 仅在独立 `mechcore rpc` 服务端启用 `timeline` Cargo feature（默认开启）时声明，`has_assets` 指示当前加载数据包/叠层是否声明了 `assets_manifest`；`solve`/`arena` 宿主对 Bot 会话仍仅开放 `["catalog", "convert", "act", "simulate"]`。

### `catalog`（请求）

无状态、纯静态地导出当前加载 [`ModPack`](../document/pack.md) 的**无损完整静态目录**（由 `packs/<id>/data/` 及叠层装配而成的 `BuildCatalog`），与 `expanded` 形态的 `state`（见 [state.md](../document/state.md)）联立构成战斗模拟与完整决策 MDP 所需的全部静态知识。服务端在主事件循环中即时响应，不读写本地磁盘文件，不占用 `--parallel` 计算槽位。

- **Params**（可选）：省略、`null`、空对象 `{}` 或 `{"build"?: "<build>"}`。
  - `build`（可选字符串）：若提供则必须等于当前加载规则包的 `compat_build`（缺省为 `pack_version`）；省略或为 `null` 时等价于当前加载规则包的兼容构建版本。传入未知键、非对象或非字符串 `build` 按 `-32602`（`usage`）拒绝；传入不匹配或空字符串按 `-32001`（`refused`）拒绝。
- **设计边界与编码约定**：
  - **版本标识与去修订号**：顶层包含 `schema_version`（当前为 `1`）与 `build`（规则包兼容构建标识 `compat_build` / `pack_version`），**不携带 `mechcore` 自身的 git `rev`/`version`**（引擎版本通过 `initialize` 响应获取）；目录内容完全由当前加载规则包与叠层数据决定；
  - **实体内联与无损存储**：各具名实体映射均以规范蛇形名称（字典序）作为 JSON 对象键，并在实体对象内直接内联原生 `id`、官方中英本地化 `localization`、部署几何（`footprint`/`deployment`）、经济属性（`price`/`card`/`economy`/`supply`）及无损战斗效果参数（原生 `Q32.32` 定点数保留精确 `i64` 原值，单位/塔标量保留提取表原值）；
  - **顶层段结构**：响应对象包含 `schema_version`、`build`、`constants`（逻辑帧率 `tick_rate`、最大帧数 `max_fight_ticks`、超距部署、核伤系数、地面火、经验与经济常量）、`bindings`（语义 ID 绑定表）、`units`（全部可部署与衍生单位）、`extra_reactor_scores`、`tower`（占地、固定双塔坐标、4 塔基础属性、摧毁 debuff 与强化表）、`maps`（1v1 地图映射、领地布局、中立水晶与地图名本地化）、`constructions`（可部署建筑及其炮台武器）、`extra_constructions`、`contraptions`（按 `category` 标记的 `shield`/`missile`/`interceptor`）、`commander_skills`（指挥官技能，按 `effect.category` 标记，战场技能附带 `deployment` 几何规则）、`technologies`（按 `<unit_name>.<tech_name>` 二级索引的单位科技）、`equipments`（装备）、`officers`（军官）、`supply_reinforcement_officers`、`blueprints`（蓝图及其连锁后继与战斗效果）、`energy_tower_skills`（能量塔技能）、`advance_teams`（开局先遣队）、`unit_reinforcements`（单位增援卡，含标记 `retired: true` 的退役兼容卡）、`opening`（开局初始化表）与 `reinforcements`（当前 1v1 增援发牌预测表）。
- **拒绝与错误**：
  - 重复复用的在途请求 `id`，或 `params` 携带未知字段/非对象/`build` 类型非字符串：返回 `-32602`（`usage`）；
  - 请求与当前加载规则包不一致的构建号或空字符串 `build`：返回 `-32001`（`refused`）。

### `assets`（请求）

无状态读取当前加载 [`ModPack`](../document/pack.md) 及其叠层的视觉资产清单（`manifest` + `i18n`）或单个已声明资产文件的原始字节（仅在独立 `mechcore rpc` 服务端开放，不向 `solve`/`arena` Bot 会话暴露）。服务端在主事件循环中即时响应，复用引擎内缓存的已校验资产包与 `.mpack` 归档索引。

- **Params**（可选）：
  - **省略、`null` 或空对象 `{}`**：导出合并后的宿主可移植资产清单：
    ```json
    { "assets": { "manifest": { ... }, "i18n": { ... } } }
    ```
    当当前加载数据包与叠层均未声明 `assets_manifest` 时返回 `{"assets": null}`。
  - **读取单个已声明资产文件**：`{"pack_id": "<pack_id>", "path": "<relative_path>"}`，按 [pack.md](../document/pack.md) 路径防逃逸与声明存在性约束读取文件字节，并以标准 RFC 4648 Base64 返回：
    ```json
    {
      "pack_id": "reference",
      "path": "assets/i18n/en.json",
      "encoding": "base64",
      "data": "eyJ1bml0cyI6..."
    }
    ```
- **拒绝与错误**：
  - 重复复用的在途请求 `id`、携带未知字段、非对象 `params`，或仅传入 `pack_id`/`path` 之一：返回 `-32602`（`usage`）；
  - 当前规则包未声明视觉资产、资产清单校验失败、路径包含 `..`/绝对路径或未在对应 `pack_id` 的 `manifest` 中声明：返回 `-32001`（`refused`）。

### `convert`（请求）

纯内存静态文档转换，从给定文档内容解析、提取并导出规范 JSON 对象（目标为 `"state"`、`"layout"`、`"fight"` 或 `"match"`）。服务端按内容自动识别源文档 `kind`，不读写本地磁盘文件，也不执行战斗模拟。

- **Params**：
  - `input`（必填，`string | object`）：源文档内容。通常为 UTF-8 YAML/JSON 文档字符串（如直接读入的 `match.yaml`、`state.yaml`、`layout.yaml` 或 `fight.yaml` 文本）；当目标为 `"state"`、`"layout"` 或 `"fight"` 时也接受与源文档对应的已解析 JSON 对象（目标 `"match"` 仅接受多段 YAML 字符串）。不接受本地文件路径；
  - `to`（必填，`"state" | "layout" | "fight" | "match"`）：目标导出形态；
  - `round`（可选 `i32`）：仅当 `input` 为 `kind: match` 且 `to` 为 `"state"` 或 `"layout"` 时合法（其他组合按 `-32602` `usage` 拒绝）。
    - `to: "state"`：提取第 `round` 回合（完整对局支持 `0`，截断对局支持流内存在的任意回合）；省略时选取流中最后一个 `state` 段（无论流止于 `state`、`action` 还是 `result`）；
    - `to: "layout"`：将对局第 `round`（须 `>= 1` 且已包含该回合决策与对应增援前提）部署终态投影为独立布局；省略时选取流中最后一个正回合的完整回合。
  - `apply_actions`（可选布尔值，默认 `false`）：仅当 `input` 为 `kind: match` 且 `to: "state"` 时合法（其他组合按 `-32602` `usage` 拒绝）。`false` 导出所选回合的**开局态**；`true` 将所选回合已记录的 `action` 序列应用于该回合开局态，导出**部署终态**（若所选回合尚无 `action` 段或决策不合法按 `refused` 拒绝）；
  - `expanded`（可选布尔值，默认 `true`）：适用于所有 `to` 目标（`"state"`、`"layout"`、`"fight"` 与 `"match"`）。
    - `to: "state"`：`true` 输出展开 `tech_loadout`、完整 `reinforce_pool` 并为可展开的 `battle_skills` 附带 `sub_effects`（见 [state.md](../document/state.md#4-展开态战场技能与-sub_effects-字段)）；`false` 输出规范紧凑形态（省略 `sub_effects`）；
    - `to: "layout"`：`true` 为可展开的 `battle_skills` 与站位 `sticky_oil_bomb` 附带 `sub_effects`；`false` 省略 `sub_effects`；
    - `to: "fight"`：`true` 输出展开战前 `battle_skills`/`sub_effects` 与完整展开 `outcome`；`false` 裁剪 `sub_effects` 与展开战损统计，输出紧凑形态；
    - `to: "match"`：控制输出的 `opening_state` 与每个 `rounds[].state` 独立状态对象的展开/紧凑形态（规则同 `to: "state"`）。
- **转换与展开规则**：
  - **`match` → `state`**：将对局头文件中的规则不变量（`build`、`reinforce`、`max_round`、`map_id`、`seed`、双边 `tech_loadout`）并入所选回合的 `state`，丢弃展示溯源字段（`source`、`name`、`elo_score`）。当 `round == 0` 且 `apply_actions == false` 时产出第 0 回合独立开局态；当 `reinforce == true` 且 `expanded == true` 时，`round == 0` 导出由 `seed` 初始化的初始普通增援池，`round >= 1` 依据初始池与当回合 `reinforce_pool` 差值展开完整活跃列表 `initial \ removed ∪ added`；当 `reinforce == false` 时省略 `reinforce_pool`。允许导出流内任意合法存在的回合（包括末回合核心已归零的终局状态）。
  - **`state` → `state`**：解析并校验独立 `kind: state`。`expanded == true` 时若存在 `tech_loadout` 则完整展开（原文档省略时保持省略）；当 `reinforce == true` 时，若源文档已有展开数组 `reinforce_pool` 则校验排序后输出，若为紧凑差值映射或省略则依据 `state.seed` 展开全量列表（缺失 `seed` 时无法推算初始池，按 `-32001` `refused` 拒绝）。
  - **`layout` / `fight` / `match` → `layout`**：`layout` 原样规范化；`fight` 剥离 `outcome` 投影为布局；`match` 在验证开局与增援一致性后将目标回合决策投影为部署后布局。
  - **`fight` → `fight`**：解析并校验独立 `kind: fight`，按 `expanded` 输出规范化展开态或紧凑态战斗文档。
  - **`match` → `match`**：按多段对局流契约（见 [match.md](../document/match.md)）校验并拆分为结构化段对象，并将头文件规则不变量并入每回合状态，使 `opening_state` 与各 `rounds[].state` 均为可直接传入 `act`/`simulate`/`timeline` 的独立 `kind: state` 对象：
    - `header`：对局首段 `kind: match` 头对象；
    - `opening_state`：若流中存在第 0 回合 `state` 段则为按 `expanded` 导出的独立 `kind: state` 开局态对象，否则为 `null`；
    - `opening`：若流中存在第 0 回合 `action` 段则为该对象，否则为 `null`；
    - `rounds`：正回合数组，元素按回合顺序列出 `{"round": <i32>, "state": <standalone state object>, "actions": <object | null>}`；
    - `result`：若流末存在 `kind: result` 终局段则为 `{"round": <i32>, "winner": "blue" | "red" | "draw", "blue": {"reactor_core": <i32>}, "red": {"reactor_core": <i32>}}`，否则为 `null`。
  - **构建校验**：对所有 `to` 目标生效——输入声明的 `build` 缺省视为当前加载规则包的 `compat_build`（缺省为 `pack_version`），若显式声明其他构建或空字符串，按 `-32001`（`refused`）拒绝（历史版本须先经 [`migrate.md`](migrate.md) 迁移）。
- **Result**：
  ```json
  {
    "source_kind": "match",
    "state": {
      "kind": "state",
      "build": "<pack_version>",
      "reinforce": true,
      "max_round": 40,
      "map_id": 1001,
      "seed": 2038621361,
      "round": 3,
      "random_state": [1, 2, 3, 4],
      "reinforce_pool": ["supply_specialist", "laser_sights"],
      "blue": {
        "tech_loadout": { "arclight": ["armor_enhancement", "range_enhancement"] },
        "reactor_core": 3800,
        "supply": 600,
        "units": [...]
      },
      "red": { ... }
    }
  }
  ```
  - `source_kind`：服务端识别出的源文档类型（`"match"`、`"state"`、`"layout"` 或 `"fight"`）；
  - `<to>`：与参数 `to` 同名的字段（`"state"`、`"layout"`、`"fight"` 或 `"match"`），承载目标导出 JSON 对象。
- **请求示例**：
  ```json
  {"jsonrpc":"2.0","id":1,"method":"convert","params":{"input":"kind: match\nbuild: <pack_version>\n...","to":"state","round":3,"apply_actions":false,"expanded":true}}
  ```
- **拒绝与错误**：
  - 未知 `to` 目标、在不支持的目标/源组合上显式传入 `round`/`apply_actions`、对 `to: "match"` 传入非字符串 `input` 或参数类型错误：返回 `-32602`（`usage`）；
  - 源文档类型与目标不兼容（如 `layout` 转 `state`、`state` 转 `layout`、`layout` 转 `fight` 等）、YAML/结构解析失败、构建版本与当前加载规则包不一致、指定 `round` 不存在、`apply_actions: true` 但目标回合缺少 `action` 段或决策非法、以及 `expanded: true` 下紧凑 `reinforce_pool` 缺少 `seed`：返回 `-32001`（`refused`）。

### `act`（请求）

无状态地校验一回合决策序列并计算执行后的状态，用于干跑（dry-run）合法性检查与部署中间态推演。不修改任何服务端或 `ref` 指向的状态。

- **Params**：
  - `context`（必填）：`{"state": <JSON object>}` 或 `{"ref": "<string>"}`；
  - `actions`（可选，默认 `{}`）：`{"blue"?: [Action, ...], "red"?: [Action, ...]}`。
    - 对 `actions` 中**显式出现**的阵营键，从 `context` 对应回合状态出发依次应用该阵营的每条决策并执行回合末序列完备性检查（如 `round: 0` 必须恰好包含一条匹配的 `choose_advance_team`，存在 `reinforce_offers` 时除非 `concede` 首条必须选择增援项或退款项，详见 [action.md](../document/action.md)）；
    - 对**省略**的阵营键，保持 `context` 中的原有状态不变且不对其执行空序列末检；若显式传入 `"red": []` 则按空序列校验红方（例如在有增援牌面回合传入空数组会被拒绝）；
    - 当双边同时出现且双方均包含 `concede` 时返回 `refused`（一回合在首个认输处终止）；
  - `expanded`（可选布尔值，默认 `true`）：控制返回的 `result.state` 形态；`true` 输出展开 `tech_loadout`、完整 `reinforce_pool` 并为可展开的 `battle_skills` 附带 `sub_effects`（见 [state.md](../document/state.md#4-展开态战场技能与-sub_effects-字段)）；`false` 输出规范紧凑编码（省略 `sub_effects`）。
- **Result**：
  ```json
  {
    "state": {
      "kind": "state",
      "build": "<pack_version>",
      "round": 1,
      "blue": {
        "supply": 50,
        "reinforce_chosen": false,
        "shop": { "buys_remaining": 1, "unlocks_remaining": 1, "contraptions_remaining": 8 },
        "units": [...]
      },
      "red": { ... }
    }
  }
  ```
  `result.state` 为完整独立 `kind: state` 对象，已按 `actions` 更新各阵营的资源态、战斗态、`shop` 剩余限额（`buys_remaining`、`unlocks_remaining`、`contraptions_remaining`）、`reinforce_chosen` 布尔标识以及部署期字段（`units[].travelling`、`units[].recovered`、`energy_tower_skills`、`battle_skills[].release`）。
- **拒绝与错误**：
  - 决策 JSON 格式或操作数类型错误：返回 `-32602`（`usage`），`data.details` 携带 `{"side": "blue"|"red", "action_index": <usize>}`；
  - 单步规则拒绝（补给不足、越界、碰撞、未解锁、缺少移动权限等）：返回 `-32001`（`refused`），`data.details` 携带 `{"side": "blue"|"red", "action_index": <usize>}`；
  - 序列末校验拒绝（如缺失开局选队或缺失增援选择）：返回 `-32001`（`refused`），`data.details` 携带 `{"side": "blue"|"red"}`。

### `simulate`（请求）

无状态地执行一次完整或有界战斗模拟，并按请求采集观察结果。从不写入 MCFR 录制文件。

- **Params**：
  - `context`（必填）：`{"state": <JSON object>}`、`{"ref": "<string>"}` 或 `{"layout": <JSON object>}`；
  - `actions`（可选，默认 `{}`）：`{"blue"?: [Action, ...], "red"?: [Action, ...]}`；仅当 `context` 为 `state` 或 `ref` 时合法（对 `layout` 传入 `actions` 按 `-32602` `usage` 拒绝）。省略的阵营视作空序列 `[]`，服务端按 [action.md](../document/action.md) 同时校验双方序列合法性；
  - `seed`（可选 `i32`）：显式指定战斗随机种子（禁止传入 `0`，`0` 返回 `-32602` `usage`）。覆盖优先级为 `params.seed` → 上下文 `state.seed` / `layout.seed`（`layout` 均缺失时按 `-32001` `refused` 拒绝）；
  - `until`（可选，默认 `"fight_end"`）：停止条件谓词（见[有限战斗模拟](#有限战斗模拟until-与-collect)）；
  - `collect`（可选，默认 `{"outcome": "outcome"}`）：命名采集投影映射（见[有限战斗模拟](#有限战斗模拟until-与-collect)）。
- **执行与投影语义**：
  - 若上下文为 `round: 0`，或双边合法动作中任一方包含 `concede`：不启动战斗模拟，直接返回 `{"tick": 0, "stop": "no_fight", "settled": false, "collect": {}}`；
  - 若上下文可推进战斗：先应用双边 `actions` 并通过 `project(state)` 投影为规范战斗布局，再由模拟器执行至 `until` 条件满足或战斗结算；若投影触及 [layout.md](../document/layout.md#表达边界与未覆盖范围) 定义的 4 类顺序敏感初始化边界，结果额外包含 `warnings` 字符串数组；
  - 当 `until` 为 `{"tick": 0}` 且 `collect` 仅请求 `"preview"` 预设时，只执行战前准备并导出开战边界预览，不推进逻辑战斗帧。
- **Result**：
  ```json
  {
    "tick": 870,
    "stop": "fight_end",
    "settled": true,
    "collect": {
      "outcome": { "blue": { ... }, "red": { ... } }
    }
  }
  ```
  其中：
  - `tick`：停止时的逻辑帧号（`0` 为已准备完成的战前部署态，后续已关闭的战斗逻辑帧从 `1` 起算）；
  - `stop`：触发停止的条件描述（正常或超时结算时为 `"fight_end"`；`until` 提前命中时返回命中的子谓词，对 `any` 返回请求顺序下首个命中的分支；未开战时为 `"no_fight"`）；
  - `settled`：布尔值，表示战斗是否已到达终局结算；
  - `collect`：按请求键名返回对应采集值；提前停止时仅结算可用的字段（如 `"outcome"`、`"core_damage"`）不会出现在 `collect` 中；
  - `warnings`（可选字符串数组）：存在顺序敏感投影告警时写出，无告警时省略。
- **拒绝与错误**：
  - `until` / `collect` 结构非法、`nth: 0`、对 `at_stop` 使用 `group_by: "object"` 或 `seed: 0`：返回 `-32602`（`usage`）；
  - `actions` 校验失败、投影布局编译校验失败或缺少可用 `seed`：返回 `-32001`（`refused`）；
  - 模拟器遇到未建模的战斗机制：返回 `-32001`（`refused`），`data.sites` 列出拒绝源码位置，`data.details` 为 `{"status": "unresolved"}`；
  - 请求被 `$/cancel` 或宿主超时取消：返回 `-32800`（`refused`）。

#### 有限战斗模拟（`until` 与 `collect`）

每一战斗逻辑帧先处理完当帧全部模拟事件并更新状态，再检验 `until` 谓词；若自然战斗结束或到达最大战斗帧数上限与 `until` 在同一帧同时满足，终局结算优先于观测停止条件。

**`until` 停止谓词**：

| 谓词写法 | 停止条件 |
| --- | --- |
| `"fight_end"` | 战斗自然结束或到达强制结算帧上限（默认）。 |
| `{"tick": <u32>}` | 已关闭第 `tick` 帧（`{"tick": 0}` 表示战前准备完成、尚未进入第 `1` 帧）。 |
| `{"event": "<event_kind>"}` | 当前帧产生至少一条指定 `EventKind` 事件。 |
| `{"count": {"where": <Filter>, "at_least": <u64>}}` | 从开战起累计满足 `where` 过滤条件的事件数达到 `at_least`。 |
| `{"metric": {"field": <Metric>, "side"?: "blue"\|"red", "formation"?: <u64>, "at_least": <i64>}}` | 停止检查时满足过滤条件的指标之和达到 `at_least`。 |
| `{"any": [<Until>, ...]}` | 任一子谓词在同一帧成立（空数组按 `usage` 拒绝）。 |
| `{"all": [<Until>, ...]}` | 全部子谓词在同一帧同时成立（空数组按 `usage` 拒绝）。 |

**`Filter` 过滤条件与 `Metric` 指标**：

- `Filter` 各可选字段按逻辑与（AND）组合：`type`（单个事件类型名或 `{"in": [<event_kind>, ...]}`，亦接受别名 `event`）、`side`（`"blue"` | `"red"`）、`formation`（MCFR 原生编队编号 `u64`，不匹配无编队对象）、`object`（`{"kind": ..., "id": ...}`）。
- 支持的 `Metric` 指标：`alive_members`（存活机甲数）、`damage_real`（累计真实伤害）、`damage_taken`（累计承受伤害）、`kills`（累计击杀数）。

**`collect` 采集投影**：

- **空对象 `{}`**：不采集任何额外输出，返回 `collect: {}`。省略 `collect` 字段等价于 `{"outcome": "outcome"}`。
- **内置预设**：
  - `"outcome"`：仅在 `settled: true` 时产出，返回与 `convert --to fight --expanded` 一致的[展开战果](../document/fight.md#展开战果expanded) `{"blue": ..., "red": ...}`（含双方 `core_damage` / `score` / `dynamic_score` / `turned_score`、全量 `units` / `summons` / `towers` / `constructions` 与稠密 `shields` / `interceptors` / `missiles` / `oils` 统计明细，不含重复布局输入）；
  - `"core_damage"`：仅在 `settled: true` 时产出，返回 `{"blue": <i64>, "red": <i64>}`；
  - `"preview"`：在战前初始化完成边界（`tick: 0`）采集完整部署预览（含单位经军官/科技/装备修正后的成员属性、预搜索锁定关系 `locks`/`locked_by` 与护盾/城墙重定向后的攻击关系 `attacks`/`attacked_by`，详见[部署预览预设](#部署预览预设preview)）；
  - `"opening_deaths"`：返回开局每支编队成员对象及其观测到的首次阵亡帧号列表 `[{"object": <ObjectRef>, "first_death_tick": <u32 | null>}, ...]`。
- **事件行投影**：`{"from": "events", "where"?: <Filter>, "select": [<Field>, ...]}`。
  - 按 MCFR 事件顺序返回匹配事件列表，可选列包括 `tick`、`ordinal`（该帧内包含被过滤事件在内的 0-based 全局序号）、`type`、`object`（事件主体引用）、`side`、`formation`、`position`（原始定点坐标 `{x, y, z}`）、`source`、`target`、`last_hit`（同帧内在此之前针对该主体的最近一次伤害事件 `{"source": ..., "amount": ...}`）；缺失字段取 `null`。
- **聚合投影**：`{"count": <Filter>}`、`{"first": <Filter>}`、`{"last": <Filter>}`、`{"nth": <usize >= 1>, "where": <Filter>}`。
  - 可附加 `"group_by": "side" | "formation" | "object"`；不分组时 `count` 返回整数、其余返回匹配帧号或 `null`；分组时返回 `[{"key": <group_key>, "value": <count | tick>}, ...]`。
- **停帧指标投影**：`{"at_stop": <Metric>, "group_by"?: "side" | "formation"}`（不支持按 `object` 分组）。不分组时返回总和整数，分组时返回按组汇总数组。按编队分组时，无编队的对象计入 `key: null` 组，未指定编队过滤条件的总和包含该组。

**请求示例**：

```json
{"jsonrpc":"2.0","id":10,"method":"simulate","params":{"context":{"state":{"kind":"state","round":1,"seed":7,"blue":{"reactor_core":4500,"supply":200,"next_index":{"unit":1,"contraption":0},"units":[{"name":"marksman","index":0,"value":100,"position":{"x":0,"y":-50}}]},"red":{"reactor_core":4500,"supply":200,"next_index":{"unit":1,"contraption":0},"units":[{"name":"arclight","index":0,"value":100,"position":{"x":0,"y":-100}}]}}},"until":{"tick":0},"collect":{"board":"preview"}}}
{"jsonrpc":"2.0","id":11,"method":"simulate","params":{"context":{"ref":"arena:r1"},"actions":{"blue":[{"type":"buy_unit","name":"crawler"}]},"until":"fight_end","collect":{"deaths":{"from":"events","where":{"type":{"in":["unit_died","building_destroyed"]}},"select":["tick","ordinal","type","object","side","formation","position","last_hit"]},"alive":{"at_stop":"alive_members","group_by":"side"},"outcome":"outcome"}}}
```

#### 部署预览预设（`preview`）

`"preview"` 预设在战前初始化边界采集当前已部署盘面的静态特征与首轮关系预测，不推进逻辑战斗帧。当 `until` 为 `{"tick": 0}` 时允许空部署阵营；若同时 `collect` 仅请求 `"preview"` 预设，则不进入帧步进循环并直接返回 `tick: 0` 结果。

- **顶层字段**：包含 `seed`（`i32`）、`seed_source`（`"layout"`）、`boundary`（`"fight_start_presearch"`）、`tick`（`0`）与按 `id` 字典序排列的 `objects` 数组。
- **坐标与量纲**：`position` 为各自所属阵营的本方坐标系米制 `{x, y, height}`（`x` 横向、`y` 朝向敌方、`height` 离地高度）；距离、速度与时间间隔均由底层 `Q32.32` 定点数转为浮点米、米/秒与秒。
- **`objects` 项字段**：每项固定包含 `id`、`kind`（`"formation"` | `"construction"` | `"contraption"` | `"building"` | `"shield"`）、`side`（`"blue"` | `"red"` | `"neutral"`）、`index`（部署索引或 `null`）、`name`、`lock_basis`、`members`、`locks`、`locked_by`、`attacks` 与 `attacked_by`：
  - 编队 `id` 为 `"blue/unit/<index>"` / `"red/unit/<index>"`，建筑为 `"<side>/construction/<index>"`（同一输入索引的原生建筑块归并于同一对象）或场地固有建筑 `"<side>/building/<name>"`，装置为 `"<side>/contraption/<index>"`，有部署索引的护盾为 `"<side>/contraption/<index>"`，无部署索引的运行时护盾为 `"shield/<shield_id>"`；
  - `members` 保留逐机甲或逐实体初始化属性（不假设同一编队内成员属性相同；不适用属性为 `null`）：编队成员含 `unit_id`、`position`、`level`、`domain`、`travelling`、`life`、`personal_shield`、`move_speed`、`collision_radius`、`attack_damage_ground`、`attack_damage_air`、`attack_range_ground`、`attack_range_air`、`damage_reduction_per_hit`、`targetable`、`visibility` 与 `skills`（`slot`、`enabled`、`attack_damage`、`attack_range`、`splash_radius`、`attack_interval`、`min_range`、`targets: {ground, air}`），伤害为减伤前有效值，不预演算条件叠层、激光递增或战中增益；建筑与拦截装置含 `building_id`、`position`、`life`、`targetable`、`attack_damage`、`attack_range`、`min_range`、`attack_interval`、`interception`（仅 `interceptor` 为 `{attack, min_range, max_range}`）；导弹含 `position`、`trigger_range`、`attack_damage`、`splash_radius`；护盾含 `shield_id`、`position`、`energy`、`radius`、`active`、`source_kind`；
  - `lock_basis` 标明初始位置关系来源：`deployment_presearch`（编队主技能开战预搜索锁定）、`initial_search_forecast`（可索敌建筑在冻结初位下的首次索敌预测）、`initial_trigger_forecast`（导弹在冻结初位下的最近触发目标查询，不实际引爆）、`none`（拦截装置、被动护盾与非索敌建筑）；
  - `locks` 与 `locked_by` 条目为 `{object, in_range, out_of_range}`，汇总成员级主技能锁定或触发关系计数并在目标侧保持等量反向条目；`travelling` 单位尚未落地，不产生有效锁定边；拦截装置仅在战斗中拦截弹道，初始 `locks` 为空；被动护盾不产生出向锁定；
  - `attacks` 与 `attacked_by` 条目为 `{object, via_lock, redirected_by, in_range, out_of_range}`，基于冻结开战位置和现有护盾/城墙拦截检查预测主技能实际攻击目标（`redirected_by` 为 `"wall"`、`"shield"` 或 `null`，`via_lock` 保持原始预搜索锁定目标）并在目标侧保留等量反向条目。该预测不推进技能状态机、不发射弹道、不预测护盾/城墙击毁，也不预测副武器或后续转火；导弹触发关系仅体现于 `locks`，被动护盾与拦截装置无 `attacks`。

### `timeline`（请求）

无状态地执行一次完整战斗模拟并导出符合 [`timeline.md`](../engine/timeline.md) 的播放时间轴文档（`schema: "mechcore.timeline"`，`schema_version: 2`），供外部回放宿主或调试沙盘直接消费。仅在独立 `mechcore rpc` 服务端启用 `timeline` Cargo feature（默认开启）时提供；不写入 MCFR 录制文件，也不维护任何服务端会话状态。

- **Params**：
  - `context`（必填）：`{"state": <JSON object>}`、`{"ref": "<string>"}` 或 `{"layout": <JSON object>}`；
  - `actions`（可选，默认 `{}`）：`{"blue"?: [Action, ...], "red"?: [Action, ...]}`；仅当 `context` 为 `state` 或 `ref` 时合法（对 `layout` 传入 `actions` 返回 `-32602` `usage`）；
  - `seed`（可选 `i32`）：显式指定战斗随机种子（禁止传入 `0`，`0` 返回 `-32602` `usage`）。对 `state`/`ref` 覆盖 `state.seed`；对 `layout` 覆盖 `layout.seed`，若两者均省略则自动生成非零种子并通过 `seed`/`seed_source` 返回；
  - `view`（可选，`"playback" | "full"`，默认 `"playback"`）：控制 `timeline.events` 裁剪级别。`"playback"` 保留全部实体轨道（包括 `units[].buffs` 的 `BuffSpan` 区间）同时省略高频逐跳 `buff_applied`/`buff_removed` 事件；`"full"` 保留完整 15 类 MCFR 事件。
- **执行与投影语义**：
  - **`context: {"state" | "ref"}`**：校验非终局并应用双边 `actions` 后投影布局并运行完整战斗，产出带完整 `opening`（含本回合净变更与部署动作日志 `actions`）、双边 `cores`（`begin`/`supply`/`tower_cards`）、`rosters`（含本回合新激活科技与报价）与 `arsenals` 的 `Timeline`；对 `round: 0` 或存在 `concede` 的无战斗回合返回 `-32001`（`refused`）；
  - **`context: {"layout"}`**：直接运行孤立布局战斗，按 [`timeline.md`](../engine/timeline.md) 约定以 `opening_from_layout` 产出 `opening`，并将双边核心 `begin`/`maximum` 置为 `1`。
- **Result**：
  ```json
  {
    "pack_fingerprint": "<blake3-hex>",
    "round": 1,
    "view": "playback",
    "seed": 42,
    "seed_source": "state",
    "timeline": {
      "schema": "mechcore.timeline",
      "schema_version": 2,
      "game_build": "<pack.compat_build>",
      "producer": "simulator",
      "round": 1,
      "ticks": 240,
      "ticks_per_second": 20,
      "...": "..."
    }
  }
  ```
  - `pack_fingerprint`：当前加载规则包（不含纯资产叠层）的 64 位小写十六进制 `blake3` 指纹，供消费端校验与 `catalog`/视觉资产缓存的一致性；
  - `round`：本回合号；
  - `view`：实际应用的事件视图（`"playback"` 或 `"full"`）；
  - `seed` / `seed_source`（可选）：实际采用的随机种子及其来源（`"state"`、`"layout"`、`"external"`、`"generated"` 等）；
  - `warnings`（可选字符串数组）：顺序敏感投影或时间轴构建告警，空时省略；
  - `timeline`：完整 `mechcore.timeline` v2 对象（服务端经流式序列化直出，不构建中间 DOM）。
- **拒绝与错误**：
  - 未启用 `timeline` feature 时返回 `-32601`（`usage`）；
  - 缺少 `params`、非法 `view`、`seed: 0`、多态 `context` 歧义、或 `context.layout` 携带 `actions`：返回 `-32602`（`usage`）；
  - 终局状态、`round: 0`、含 `concede` 回合、非法决策、布局编译失败或模拟器遇到未建模机制（附带 `sites`）：返回 `-32001`（`refused`）；
  - 请求被 `$/cancel` 取消：返回 `-32800`（`refused`）。

### `$/cancel`（通知）

请求取消一条仍在队列或工作线程中执行的计算请求（不携带 `id`，服务端不回复响应）。

- **Params**：`{"id": <u64 | string>}`。
- **行为**：若目标 `id` 对应仍在排队的请求，立即将其移出队列并返回 `-32800` 取消错误；若目标正在工作线程运行，则置位该请求专属的取消标志促使其尽早退出并返回 `-32800`；若目标 `id` 不存在或已完成响应，静默忽略。

---

## 错误分类

所有失败均以 JSON-RPC 2.0 `error` 响应返回，其中 `error.data` 嵌入符合 [`cli.md`](cli.md#错误分类) 契约的 `mechcore.error` 对象，使调用方能精确区分可修正重试的拒绝与不可恢复的错误：

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "error": {
    "code": -32001,
    "message": "insufficient supply",
    "data": {
      "schema": "mechcore.error",
      "kind": "refused",
      "operation": "act",
      "reason": "insufficient supply",
      "details": { "side": "blue", "action_index": 2 }
    }
  }
}
```

| JSON-RPC `code` | `error.data.kind` | 含义 | 调用方处理 |
| --- | --- | --- | --- |
| `-32700` | `usage` | 行内容不是合法 JSON（响应 `id` 为 `null`） | 修正编码格式 |
| `-32600` | `usage` | 缺少 `"jsonrpc": "2.0"`、非法 `id`（如 `null`）或空批量 `[]` | 修正帧结构 |
| `-32601` | `usage` | 未知方法名（或当前会话能力未启用该方法） | 检查 `initialize` 能力列表 |
| `-32602` | `usage` | 参数类型错误、重复在途 `id`、多态 `context` 歧义、无效谓词或 `seed: 0` | 修正请求参数 |
| `-32001` | `refused` | 规则不允许：非法决策、布局编译失败、未建模战斗机制（附带 `sites`）、缺失/失效 `ref`、`convert` 不支持的文档类型/缺席回合/缺少展开所需 `seed` | 依据 `reason`/`details` 修改决策或跳过不支持机制 |
| `-32800` | `refused` | 请求被 `$/cancel` 或宿主超时取消 | 按需重新发起 |
| `-32002` | `unavailable` | 运行依赖不可用或过载 | 退避或等待环境恢复 |
| `-32603` | `failed` | 内部序列化错误、配置损坏或未预期 I/O 失败 | 中止并检查环境 |

---

## 待决问题

1. **候选动作枚举与跨回合推进方法**：是否在 `mechcore rpc` 中增设无状态的合法动作及依存费用枚举（`candidates`）和跨回合开局转移函数（`advance`）。
2. **`convert` 扩展目标**：`convert` 未来是否增设 `"problem"`（一次导出 `state` 与 `history`）目标。
3. **独立服务端的只读快照缓存（`context/pin` 与 `context/unpin`）**：当独立调用方在同一局面上发起数百次反事实推演时，是否提供显式内容寻址句柄注册接口以省去重复解析开销。
4. **`simulate` 编队标识对齐**：`simulate` 中的 `group_by: "formation"` 与 `opening_deaths` 是否应统一或并行提供与 `preview` 一致的布局编队标识（如 `"blue/unit/<index>"`），避免消费方在 MCFR 内部编号与部署索引之间二次映射。
