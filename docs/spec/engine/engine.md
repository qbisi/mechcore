# Mechcore 引擎门面契约（Engine）

## 范围

本契约定义 `mechcore-engine`（`crates/engine`）作为 `mechcore` 规则、模拟、结算与时间轴投影的统一 Rust 库门面接口：

- 显式 `ModPack` 数据包加载与实例门面（`MechEngine`、`PackInfo`），覆盖运行时外部目录、`.mpack` 归档与 RFC 7396 overlay 叠加（数据包规范见 [`pack.md`](../document/pack.md)）；
- 单版本静态目录查询与无损 JSON 导出，以及按需只读视觉/本地化资产加载与文件字节读取（`MechEngine`）；
- 基于内容的文档类型识别、流式文件读取与对局布局投影（`document`）；
- 无状态部署决策校验与状态转移（`StateContext`）、跨回合无状态推进（`advance`），以及内存内 1v1 整场回合推进（`MatchGame`）（`state`）；
- 可取消的战斗模拟、零帧战前部署预览（`preview`）与战果提取（`simulate`、`outcome`）；
- 不依赖 HTML 模板或前端视觉资产的回放时间轴（`Timeline`）会话准备与单回合计算（`timeline`）；
- 统一结构化错误分类（`error`）。

与兄弟契约的分工：

- [`cli.md`](../mechcore/cli.md)：定义命令行入口、退出码及文件级动词（`verify`、`convert`、`diff`、`query`、`format`、`migrate`）与 `rpc` / `solve` / `arena` 命令表面；
- [`rpc.md`](../mechcore/rpc.md) 与 [`arena.md`](../mechcore/arena.md)：定义 JSON-RPC 2.0 线路帧协议、并发计算池及 Bot 子进程调度；其底层目录导出、决策校验、有界模拟与对局推进均委托给本契约；
- [`state.md`](../document/state.md)、[`action.md`](../document/action.md)、[`layout.md`](../document/layout.md)、[`fight.md`](../document/fight.md) 与 [`match.md`](../document/match.md)：定义各类文档形态、14 种决策转移规则与投影语义；
- [`mcfr.md`](../mcfr/mcfr.md)：定义 MCFR 录制档案结构、对象标识与内容哈希；
- [`stream.md`](../mcfr/stream.md)：定义模拟器、外部实时录制器与归档读取器共享的 `FrameStream` / `FrameSink` 流式帧接口契约；
- [`timeline.md`](timeline.md)：定义 `Timeline`（`schema: "mechcore.timeline"`，`schema_version: 2`）的完整字段契约、语义键与流式投影规则、规范形式以及引擎层与渲染宿主层的职责边界。

明确不在本契约范围内的内容：

- **无交互与持久化会话管理**：本 crate 不管理录像列表、文件监控、试验场撤销栈、用户配置、HTTP 服务或桌面 IPC；这些由上层宿主应用（如 Tauri 应用或命令行工具）持有；
- **无前端页面与视觉资产**：本 crate 不生成 HTML 页面，不内嵌 CSS/JS、字体、单位头像、技能图标或原生效果文案（如 `officers.json`）；前端所需实体名称、价格、占地几何与中英本地化统一经由 `MechEngine::export_catalog_json` 导出的静态目录提供，视觉素材归上层应用管理；
- **无命令行工具链与外部进程依赖**：本 crate 不包含 SQLite 查询引擎、火焰图采样、真机进程通信 或 Bot 子进程启动逻辑。

---

## 模块与公共类型总览

| 模块 | 核心类型 / 入口 | 职责 |
| :--- | :--- | :--- |
| 根模块（`engine`） | `MechEngine`、`PackInfo` | 持有 `Arc<SimulationCatalog>` 的显式数据包门面：`load_pack`、`load_pack_with_overlays`、`load_resolved_profile`、`from_pack`、`from_pack_json`、`from_pack_json_with_behaviors`、`from_simulation_catalog`，并将目录导出、资产读取、文档解析、决策推演、战斗模拟、战果提取与时间轴计算绑定到显式注入的数据包 |
| `document` | `DocumentKind`、`identify`、`read_file` | 纯数据包无关的文档内容识别（委托 `mechcore-document::identify`）与流式文件读取 |
| `assets` / `pack_profile` / `rules` | 子模块重导出（`mechcore_document::{assets, pack_profile, rules}`） | `ModPack` 视觉/本地化资产清单、声明式 Profile 解析与无战斗模拟确定性规则（商店定价、10 m 网格、单边部署校验、终局判定），保持在子模块命名空间下不向根模块平铺 |
| `side` | `Side` | 1v1 双方阵营枚举（`Blue` / `Red`），统一席位索引与镜像部署标记 |
| `state` | `StateContext`、`ActActions`、`RawActActions`、`ActResult`、`PreparedFight`、`PreparedCombat`、`AdvanceOptions`、`StatelessAdvance`、`MatchGame`、`MatchOptions`、`AdvanceResult` | 单回合无状态部署上下文（单边校验委托 `SideDeployer`，支持类型化与原始 JSON 动作步进/战前准备）、无状态跨回合战斗结算推进（`StateContext::advance` / `MechEngine::advance`）与整场对局开局发牌/推进 |
| `simulate` | `ObservationOutput`、`ObservationPlan`、`SimulationOptions`、`SimulationResult`、`SimulationComparison`、`Parallelism`、`Record` | 全路径支持协作式取消（`&AtomicBool`）的战斗模拟选项与输出类型；模拟、录制比对、零帧战前预览与观测计划执行统一经由 `MechEngine` 门面调用 |
| `outcome` | `Reading` | 委托 `mechcore-mcfr::outcome` 从 MCFR 录制或结算证据提取紧凑/展开态 `Fight` 战果并映射统一 `Error`（入口经由 `MechEngine` 门面调用） |
| `timeline` | `Timeline`、`TimelineView`、`PreparedSession`、`RoundSpec`、`ComputedRound`、`compute_round`、`compute_round_cancellable` | （受 `timeline` Cargo feature 控制，外部二进制回放支持受 `convert` feature 控制）将可回放文档、布局、状态或录制按需投影为纯数据 `Timeline` 并支持视图裁剪（门面入口位于 `MechEngine`） |
| `error` | `Error`、`ErrorKind`、`Result<T>` | 统一可判定错误分类、模拟器拒绝位置（`sites`）与结构化详情（`details`） |

---

## 显式数据包门面（`MechEngine`）

`MechEngine` 持有单个已编译的 `Arc<SimulationCatalog>`（内部封装 `Arc<CompiledCatalog>` 与全部战斗规则表），是所有上层宿主（`mechcore` CLI、`mechbench`、外部 Rust 集成方）的统一入口：

- **构造与叠加**：
  - `MechEngine::load_pack(path)`：从磁盘 `ModPack` 目录或 `.mpack` 归档（见 [`pack.md`](../document/pack.md)）加载并编译；
  - `MechEngine::load_pack_with_overlays(path, overlays)` / `MechEngine::load_resolved_profile(&ResolvedProfile)`：在基础数据包之上按序应用零个或多个 RFC 7396 JSON Merge Patch overlay（或已解析的 `ResolvedProfile`）后编译；
  - `MechEngine::from_pack(pack)` / `MechEngine::from_pack_json(manifest, catalog, aliases)` / `MechEngine::from_pack_json_with_behaviors(manifest, catalog, aliases, behaviors)`：从已加载内存 `ModPack` 或纯 JSON 字符串（用于嵌入式宿主、RPC 与测试环境）构建引擎；
  - `MechEngine::from_simulation_catalog(Arc<SimulationCatalog>)`：包装外部预编译目录。
- **元数据、目录与资产查询**：
  - `catalog()` / `simulation_catalog()` / `game_build()` / `default_map_id()` / `pack_info() -> PackInfo`（返回 `id`、`version`、`compat_build`、内容指纹 `fingerprint` 及可选 `behavior_machines`）；
  - `require_build(build: Option<&str>) -> Result<String>`：校验声明构建号；`None` 默认取当前加载规则包的 `compat_build`，传入空字符串或与当前包不匹配的版本按 `Refused` 拒绝；
  - `export_catalog_json(build: Option<&str>) -> Result<serde_json::Value>`：校验可选 `build` 后导出与 [`rpc.md` 的 `catalog` 方法](../mechcore/rpc.md#catalog请求) 同构的无损 JSON 静态目录（含 `schema_version`、`build` 及全部实体配置与中英本地化字段）；
  - `has_assets()` / `load_assets()` / `export_assets_json()` / `read_asset_bytes(pack_id, rel_path)` / `with_loaded_assets(LoadedAssets)`：按需只读加载、叠层合并、重定基校验并导出当前 `ModPack` 的 `assets/manifest.json` 与 `assets/i18n/`（无宿主绝对路径泄漏；纯仿真加载不触发资产文件 I/O，也不影响 `fingerprint`）；`read_asset_bytes(pack_id, rel_path) -> Result<Vec<u8>>` 按声明白名单与防逃逸规则从缓存资产（目录、磁盘 `.mpack` 或内存 `.mpack`，复用已索引归档句柄）读取单个已声明资产文件的原始字节，当前包未声明资产、路径非法/未声明或读取失败时按 `Refused` 拒绝；
  - `scope(f)`：在当前线程为 `mechcore-document` 的 serde 与辅助调用绑定该数据包的 RAII 作用域（Rayon 并行模拟工作线程一律显式传递 `&SimulationCatalog`，不依赖线程局部状态）。
- **门面方法**：
  - 文档与投影：`parse_layout`、`parse_fight`、`fight_to_json`、`project_match`、`require_build`；
  - 模拟与战果：`simulate_fight`、`fight_outcome`、`simulate_recording`、`compare_recording`（`archive`）、`preview_layout`、`simulate_observed`、`open_recording`（`archive`）、`recording_fight`（`archive`）、`recording_fight_expanded`（`archive`）、`read_outcome`、`read_outcome_expanded`、`observed_outcome`、`observed_outcome_expanded`；
  - 状态与对局：`state_context`、`state_context_from_json`、`state_context_from_yaml`、`advance`、`new_match`、`load_match_file`、`reopen_match`；
  - 时间轴（`timeline` feature）：`prepare_session`、`compute_round`、`compute_round_cancellable`、`timeline_from_recording`、`timeline_from_layout`、`timeline_from_state`（`timeline::compute_round` 与 `timeline::compute_round_cancellable` 亦因 `RoundSpec` 内嵌 `Arc<SimulationCatalog>` 可直接按回合规格调用）。

所有可选 Cargo feature（`archive`、`parallel`、`timeline`、`convert`）默认关闭（`default = []`），由上层宿主按需显式启用；所有需要 `ModPack` 上下文的操作统一经由 `MechEngine` 实例访问，不保留依赖线程局部状态的顶层过渡自由函数。

---

## 文档识别与投影（`document`）

### `DocumentKind`

引擎依据内容本身识别核心文档形态（启用可选 `convert` 特性时另支持识别外部二进制回放），从不依赖文件名或扩展名：

| 枚举变体 | `name()` | 内容判定规则 |
| :--- | :--- | :--- |
| `Layout` | `"layout"` | YAML 首段声明 `kind: layout` |
| `Fight` | `"fight"` | YAML 首段声明 `kind: fight` |
| `Match` | `"match"` | YAML 首段声明 `kind: match` |
| `State` | `"state"` | YAML 首段声明 `kind: state` |
| `Action` | `"action"` | YAML 首段声明 `kind: action` |
| `Mcfr` | `"mcfr"` | 以 ZIP 本地文件头 `PK\x03\x04` 开头 |
| 外部回放（可选 `convert` 特性） | 外部回放类型名 | 符合可选 `convert` 模块支持的外部二进制回放魔数头 |

- `identify(bytes: &[u8]) -> Result<DocumentKind>`：对内存字节切片识别文档类型。无法识别、缺失 `kind` 字段、或 YAML 伪造二进制录制/回放 `kind` 均按 `Refused` 拒绝；HTML 文档不属引擎识别范围，按 `Refused` 拒绝。
- `read_file(path: &Path) -> Result<(DocumentKind, Vec<u8>)>`：读取文件并识别类型。
  - 若 `path` 为目录，按 `Usage` 拒绝；
  - 若为 `DocumentKind::Mcfr`，仅校验前 4 字节魔数并返回空 `Vec<u8>`，避免把大体积录制档案读入内存（调用方直接用 `McfrReader::open(path)` 打开）；
  - 其余类型返回完整文件字节；I/O 失败返回 `Failed`，内容不合法返回 `Refused`。
- `project_match(economy, opening, actions, round, map_id, seed) -> Result<Deployment>`：将一回合开局状态与双边决策投影为规范战斗布局（`Layout`）、部署后状态（`State`）与顺序敏感告警列表；任一决策或站位违规按 `Refused` 拒绝。

---

## 状态转移与对局推进（`state`）

### 1. 无状态部署上下文（`StateContext`）

`StateContext` 封装一份不可变的独立回合状态（`StandaloneState`，覆盖 `round == 0` 开局选队与 `round >= 1` 部署回合），供部署交互干跑校验、试验场投影与 RPC 服务共享：

- **构造**：
  - `MechEngine::state_context(state)` / `MechEngine::state_context_from_json(value)` / `MechEngine::state_context_from_yaml(bytes)`（或底层 `StateContext::from_standalone_with(simulation, state)` / `StateContext::from_json_state_with(simulation, value)`）：解析并强制校验有效构建等于当前加载 `ModPack` 的 `compat_build`（缺省为 `pack_version`）；非 JSON 对象返回 `Usage`，解析或版本错误返回 `Refused`。
- **单边步进与校验**：
  - `step_side_actions(side, actions: &[Action], cancel)` 与 `step_raw_side_actions(side, raw: &[Value], cancel)`：按序校验每条决策（开局合法性、科技配置携带检查、资源/商店限额、落地碰撞与领地编译），记录部署顺序告警；
    - 取消时返回 `Cancelled`；
    - 某条动作操作数格式非法返回 `Usage`，规则违规返回 `Refused`，并在 `error.details` 中携带 `{"side": "blue"|"red", "action_index": <usize>}`；
    - `concede` 之后出现后续动作按 `Refused` 拒绝。
  - `finish_side_actions(side, actions, position, either_conceded)`：执行序列末完备性检查（第 0 回合必须恰好选择一条合法先遣队；存在增援牌面且未认输时必须完成选择；部署终态可通过站位编译）。失败返回 `Refused` 并附带 `{"side": "blue"|"red"}`。
- **无状态推演（`act` / `act_raw`）**：
  - `act(ActActions { blue, red }, cancel) -> Result<ActResult>` 与 `act_raw(RawActActions { blue, red }, cancel) -> Result<ActResult>`：仅对显式传入的阵营应用类型化决策（`&[Action]`）或原始 JSON 决策（`&[Value]`）并执行末检，省略阵营保持原态不变；已终局状态（`reactor_core <= 0`）或双方同回合同时 `concede` 按 `Refused` 拒绝（`act_raw` 对非法动作 JSON 返回 `Usage` 并携带 `details: {"side", "action_index"}`；末检失败携带 `details: {"side"}`）。返回更新后的 `StandaloneState`、`warnings` 与 `either_conceded`。
- **布局投影与战前准备（`project_layout` / `prepare_combat_raw`）**：
  - `project_layout(actions: &TurnActions, seed: Option<i32>, cancel) -> Result<Option<(Layout, Vec<String>)>>`：校验双边类型化序列后投影为战斗布局；`seed == Some(0)` 返回 `Usage`；已终局态返回 `Refused`；第 0 回合或任一方认输时返回 `Ok(None)`（不开战）。
  - `prepare_combat_raw(blue_raw: &[Value], red_raw: &[Value], seed: Option<i32>, cancel) -> Result<PreparedCombat>`：解析并校验双边原始 JSON 动作并投影战斗布局，供 `simulate` 与 `timeline` 等上层入口复用；`seed == Some(0)` 或动作 JSON 非法返回 `Usage`，已终局态、双边同时认输或规则/投影失败返回 `Refused`。第 0 回合或任一方认输时返回 `PreparedCombat::NoFight { conceded, warnings }`；可开战回合返回 `PreparedCombat::Fight(Box<PreparedFight>)`，其中 `PreparedFight` 包含已解析 `actions: TurnActions`、部署终态 `deployed: State`、投影布局 `layout: Layout`、生效种子 `seed: i32` 与顺序告警 `warnings: Vec<String>`。
- **无状态跨回合推进（`MechEngine::advance` / `StateContext::advance`）**：
  - `MechEngine::advance(&self, state: &StandaloneState, actions: &TurnActions, options: AdvanceOptions, cancel: &AtomicBool) -> Result<StatelessAdvance>`（亦作为 `StateContext::advance(&self, actions, options, cancel)` 方法提供）：从任意回合开局态出发，无状态地校验双边动作并推进一整回合，与 `MatchGame::advance_round` 保持完全等价的转移、发牌与结算语义：
    - 要求输入 `state` 为未终局的回合开局态（`is_round_opening()`），传入已终局态或部署中间态按 `Refused` 拒绝；`options.seed == Some(0)` 按 `Usage` 拒绝；
    - 任一方认输时跳过战斗，立即返回 `next_state: None` 与终局 `result: Some(MatchResult)`；
    - 第 0 回合对双边执行开局预测转移并初始化第 1 回合增援检查点，返回第 1 回合 `StandaloneState`；
    - 第 `round >= 1` 回合投影布局、执行战斗模拟（`options.capture_recording == true` 时在单次内存模拟中同时产出结算 `fight` 与回放用 `recording: Some(MemoryRecording)`）、执行回合结算并按 `state.effective_reinforce()` 发下回合增援牌面（开启增援时要求 `state.map_id` 存在且第 `round >= 1` 回合具备有效 `random_state`，否则按 `Refused` 拒绝）；
    - 当回合触及 `max_round` 且双方核心均仍为正时，返回终局 `result` 与 `next_state: None`；发生核心归零击杀时，返回终局 `result` 并附带反映归零核血的 `round + 1` 终局 `next_state`。

### 2. 整场 1v1 对局推进（`MatchGame`）

`MatchGame` 在内存中持有推进中的规范 `Match` 文档，无外部文件写副作用，供 `mechcore arena` 与人机对战宿主驱动整场对局：

- `MechEngine::new_match(seed, map, options: MatchOptions) -> Result<MatchGame>`（底层 `MatchGame::new_match_with`）：按指定或随机正整数种子初始化地图、双边玩家独立随机种子、标准或全科技配置及第 0 回合先遣队发牌；`seed <= 0`、`max_round < 1`、`base_core <= 0` 或不支持的地图按 `Refused` 拒绝。
- `MechEngine::load_match_file(path, round, max_round, base_core)` / `MechEngine::reopen_match(document, round, max_round, base_core)`（底层 `MatchGame::load_match_file_with` / `MatchGame::reopen_match_with`）：从既有对局文档的第 `round` 回合开局检查点续跑，清除该回合及之后的未结算动作与终局段；目标回合不存在、版本与当前加载 `ModPack` 不一致、参数越界、在非第 0 回合传入 `base_core` 或检查点已终局均按 `Refused` 拒绝。
- `round()`、`over()`、`set_player_names([blue, red])`、`match_document()`、`canonical_yaml()`、`standalone_opening()`、`problem_json(ref_id)`：只读查询当前回合、终局判定与导出当回合不可变开局态或 `solve` 问题载荷。
- `advance_round(answers: TurnActions, capture_recording: bool, cancel: &AtomicBool) -> Result<AdvanceResult>`：
  - 将双方已校验决策写入当前回合；
  - 若存在认输，写入终局 `MatchResult` 并返回 `fight: None, recording: None`；
  - 第 0 回合执行开局预测转移并推进至第 1 回合开局态（含增援发牌与检查点更新）；
  - 第 `round >= 1` 回合执行战斗模拟、战果提取与回合结算（核心扣血、单位经验升级、留存装置/地形更新、下回合增援发牌或终局 `MatchResult`）；
  - 当 `capture_recording == true` 时，战斗仅执行一次内存录制模拟，同时返回官方结算 `fight` 与可供回放投影的 `recording: Some(MemoryRecording)`；
  - 模拟被取消返回 `Cancelled`，模拟遇未建模机制或结算失败返回 `Failed`（保留底层 `sites`）。

---

## 战斗模拟、预览与战果提取（`simulate`、`outcome`）

### `simulate`（经由 `MechEngine` 门面调用）

- `MechEngine::simulate_fight(layout: &Layout, record: Record<'_>, options: &SimulationOptions<'_>) -> Result<SimulationResult>`：按 `SimulationOptions`（`seed`、`parallelism`、`cancel`、`allow_generated_seed`）运行单回合模拟。
- `MechEngine::fight_outcome(layout: Layout, cancel: &AtomicBool) -> Result<Fight>`：运行完整战斗模拟并提取紧凑战果；保留模拟器拒绝 `sites` 与 `Cancelled` 状态。
- `MechEngine::simulate_recording(layout: &Layout, seed: Option<i32>, parallelism: Parallelism, cancel: &AtomicBool) -> Result<(SimulationResult, MemoryRecording)>`：在内存中运行可取消的完整模拟并保留全部逐帧快照与事件录制。
- `MechEngine::compare_recording(recording: &McfrReader, cancel: &AtomicBool) -> Result<SimulationComparison>`（`archive` feature）：复现录制内嵌布局并逐帧比对规范哈希与身份清单。
- `MechEngine::preview_layout(layout: Layout, cancel: &AtomicBool) -> Result<serde_json::Value>`：执行零帧战前初始化（`until: {"tick": 0}`、`collect: {"board": "preview"}`），返回与 [`rpc.md` 部署预览预设](../mechcore/rpc.md#部署预览预设preview) 完全一致的 JSON 对象（含修正后成员属性、`locks`/`locked_by` 与护盾/城墙重定向后的 `attacks`/`attacked_by`）。允许空阵营布局；构建不匹配或站位编译失败返回 `Refused`。
- `MechEngine::simulate_observed(layout, is_tick_zero, plan, cancel, parallelism) -> Result<ObservationOutput>`：按 `ObservationPlan` 执行有界或完整模拟并填充请求的展开 `"outcome"` 投影；未建模拒绝附加 `details: {"status": "unresolved"}` 及 `sites`。

### `outcome`（经由 `MechEngine` 门面调用）

委托 `mechcore-mcfr::outcome` 从磁盘 MCFR（`open_recording`、`recording_fight`、`recording_fight_expanded`，均受 `archive` feature 控制）、任意内存/磁盘 `Recording`（`read_outcome`、`read_outcome_expanded`，返回 `outcome::Reading`）或模拟器流式证据（`observed_outcome`、`observed_outcome_expanded`）提取规范紧凑或展开态 `Fight` 战果。录制缺少必需结算事实或版本与当前加载 `ModPack` 不一致时按 `Refused` 拒绝。

---

## 时间轴输出（`timeline`，受 `timeline` Cargo feature 控制）

`timeline` 模块将任意可回放输入投影为前端无关的纯数据 `Timeline`（`schema: "mechcore.timeline"`，完整字段契约、实体轨道、攻击周期、实时编队经验/战损统计与 15 类事件流见 [`timeline.md`](timeline.md)）。不需要回放渲染的外部宿主可关闭 `timeline` feature 以裁剪依赖。

- **`TimelineView` 与 `Timeline::apply_view(view)`**：
  - `TimelineView::Playback`（默认）：保留全部实体轨道（包括 `Unit.buffs` 的 `BuffSpan` 区间），同时就地省略 `events` 中的高频逐跳 `buff_applied` / `buff_removed` 事件；
  - `TimelineView::Full`：无损保留完整 15 类 MCFR 事件。
- `MechEngine::prepare_session(kind, input_path, bytes, seed, round_filter) -> Result<PreparedSession>`：
  - 接受 `Layout`、`Fight`、`Match` 以及可选 `convert` 特性启用的外部二进制回放等可模拟输入；传入 `Mcfr`、`State` 或 `Action` 按 `Refused` 拒绝（下游回放统一由布局/状态文档即时模拟演算，不直接播放离线 `.mcfr` 录制档案）；
  - 非 `Layout` 输入传入 `seed` 按 `Usage` 拒绝；
  - 对历史版本的 `Layout`、`Fight`、`Match` 自动执行透明升级投影；
  - 对 `Match` 与外部整局回放自动排除无完整决策的尾部开局回合与认输回合，并为每个可玩回合生成稳定的 `blake3` 内容缓存键（`RoundSpec.key`）；无任何可玩回合时按 `Refused` 拒绝。
- `MechEngine::compute_round(spec: &RoundSpec) -> Result<ComputedRound>` / `MechEngine::compute_round_cancellable(spec: &RoundSpec, cancel: &AtomicBool) -> Result<ComputedRound>`（亦提供模块自由函数 `timeline::compute_round` / `timeline::compute_round_cancellable`）：按需运行单回合可取消模拟（经由 [`FrameSink`](../mcfr/stream.md) 流式驱动 `TimelineBuilder`）并组装完整 `Timeline` 与非致命降级告警（`warnings`，如幸存者归因失败回退团队总分）。
- `MechEngine::timeline_from_recording(recording: &dyn Recording) -> Result<(Timeline, Vec<String>)>`：直接从任意 `Recording`（例如 `MatchGame::advance_round(..., true, ...)` 或 `advance(..., AdvanceOptions { capture_recording: true, .. }, ...)` 产出的 `MemoryRecording`）生成带部署等级、原生技能 `trigger_tick` 与幸存者归因的 `Timeline`；不二次初始化模拟器。
- `MechEngine::timeline_from_layout(layout: &Layout, seed: Option<i32>, parallelism: Parallelism, cancel: &AtomicBool) -> Result<ComputedRound>`：直接从独立 `Layout` 运行单回合可取消模拟并构建 `ComputedRound`（与 `compute_round_cancellable` 共享单回合布局模拟与时间轴投影管线，按 `opening_from_layout` 产出开战首帧并将双边核心 `begin`/`maximum` 置为 `1`）。
- `MechEngine::timeline_from_state(ctx: &StateContext, actions: &TurnActions, deployed_sides: [&SideState; 2], layout: &Layout, seed: i32, seed_source: &'static str, parallelism: Parallelism, cancel: &AtomicBool) -> Result<ComputedRound>`：从回合开局 `StateContext`、已校验 `TurnActions`、部署终态 `deployed_sides` 与投影战斗布局 `layout` 直接运行单回合可取消模拟并构建包含完整 `opening`、`cores`、`rosters` 与 `arsenals` 富化信息的 `ComputedRound`。
- **无视觉资产与展示文案内嵌约定**：
  - `Timeline` 仅输出与 MCFR 同源的逻辑事实与 `ModPack` 语义键（如 `units[].kind`、`units[].skills[].skill_key`、`arsenals` 与 `cores[].officers[].key`），不内嵌前端图标表、视觉样式参数、展示名称或效果说明文案；多语言文案与视觉素材统一由上层宿主按语义键从 [`ModPack` 资产与本地化清单](../document/pack.md#视觉与本地化资产清单assets)关联。

---

## 错误分类

所有操作统一返回 `mechcore_engine::Error`，通过 `ErrorKind` 供调用方做确定性分流（无需解析错误文本）：

| `ErrorKind` | `name()` | 语义 | 附带字段 | 调用方处理 |
| :--- | :--- | :--- | :--- | :--- |
| `Usage` | `"usage"` | 参数非法、目录误作文件、JSON 结构/操作数类型错误、`seed == 0` | 动作级解析错带 `details: {"side", "action_index"}` | 修正调用参数或提示输入格式错误 |
| `Refused` | `"refused"` | 规则拒绝：无法识别文档、构建版本不匹配、非法决策、站位编译失败、未建模战斗机制、无可用回合 | 动作规则错带 `details: {"side", "action_index"}`；末检错带 `{"side"}`；未建模模拟错带 `sites` 与 `{"status": "unresolved"}` | 向用户展示违规原因并允许修正重试，或跳过不支持机制 |
| `Cancelled` | `"cancelled"` | 调用方通过 `AtomicBool` 主动取消了在途校验或模拟 | 无 | 丢弃旧结果并响应最新交互请求 |
| `Failed` | `"failed"` | 文件 I/O 失败、目录/配置加载失败、序列化异常或未预期内部状态不一致 | 回合结算模拟拒绝可透传 `sites` | 中止当前操作并上报诊断日志 |

---

## 待决问题

1. **孤立布局的直接动作编辑原语**：`StateContext` 基于包含经济字段的 `StandaloneState` 校验 14 种决策；对于无经济约束的试验场自由摆盘编辑，是在 `mechcore-engine` 中补充独立于经济的 `Layout` 编辑校验接口，还是由上层构造大额补给的沙盒 `StandaloneState` 复用 `StateContext` / `SideDeployer`。
2. **JSON-RPC 线路层暴露 `advance`**：无状态跨回合推进已在 `mechcore-engine` 库层导出，是否在 [`rpc.md`](../mechcore/rpc.md#待决问题) 中同步新增对应的 `advance` RPC 方法。
