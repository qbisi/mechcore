# MCFR 帧流与消费者接口契约（FrameStream / FrameSink）

## 范围

本契约定义单回合战斗逐帧事实在任意生产者（战斗模拟器、外部实时录制器或归档读取器）与任意消费者（归档写入器、纯哈希校验器、时间轴投影器、流式观察器或实时沙盘渲染端）之间传输的统一流式接口 **`FrameStream` / `FrameSink`**，由 `mechcore-mcfr` 拥有。

本契约覆盖：

- 流头部元数据（`FrameHeader`）、增量实体身份通知（`IdentityDelta`）与中止原因（`AbortReason`）的数据语义；
- `FrameSink` 的四阶段主生命周期（`on_start`、`on_tick`、`on_finish`、`on_abort`）与可选实时身份增量钩子（`on_identity_delta`）；
- 生产者规范化前置条件、乱序结算收敛义务、失败毒化（poisoning）语义与提前终止（`EarlyStop`）约束；
- 核心哈希事实流与可选非哈希旁路观测事件及完全位于 MCFR 之外的外部诊断探针的职责隔离。

与兄弟契约的分工：

- [`mcfr.md`](mcfr.md)：定义 `WorldSnapshot`、`TransitionEvents`、`Identities`、`Settlement` 的完整 Schema、ZIP64 + Parquet 物理归档封装、BLAKE3 内容哈希与入哈希准入条件；
- [`timeline.md`](../engine/timeline.md)：定义消费本流式契约的 `TimelineBuilder` 投影语义与输出格式；
- [`engine.md`](../engine/engine.md)：定义面向宿主的 Rust 门面入口、取消令牌与会话编排；
- [`pack.md`](../document/pack.md)：定义运行时 `ModPack` 数据包与规则指纹（`fingerprint`）。

明确不在本契约范围内的内容：

- **物理文件封装与压缩编码**：归属 [`mcfr.md`](mcfr.md) 中的 `McfrWriter` / `McfrReader` 实现细节；
- **特定外部工具的诊断探针**：外部录制器采集的内部求解探针完全位于 MCFR 容器与核心 `FrameSink` 接口之外，由外部工具独立写入旁路探针目录；
- **前端展示文案与视觉资产**：帧流只传输战斗物理与逻辑事实，不携带图标、3D 挂点、特效颜色或自然语言文本。

---

## 核心数据类型

### `FrameHeader`

流启动时一次性交付的不可变上下文头：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `producer` | `Producer` | 是 | 生产者类别（`simulator` 或 `game`） |
| `game_build` | `string` | 是 | 规则包兼容构建标识（对齐当前加载 `ModPack` 的 `compat_build`），禁止为空 |
| `pack_fingerprint` | `string` | 否 | 当前加载 `ModPack` 规则数据的 64 位小写十六进制 `blake3` 指纹（纯资产叠层不影响该值） |
| `context` | `DurableContext` | 是 | 逻辑步长与战斗回合号等持久化上下文，须通过 [`mcfr.md`](mcfr.md) 合法性校验 |
| `layout` | `Layout` | 是 | 已规范化的战斗起始布局（含非零 `seed` 与显式 `game_build`，且 `layout.game_build == game_build`、`context.match_seed == layout.seed`） |

### `IdentityDelta`

用于支持边算边播与实时沙盘模拟的可选增量身份批次，结构与 [`mcfr.md`](mcfr.md#实体清单identitiesjson) 的 7 组身份列表同构，但仅包含自上一通知以来新出现或首次确立归属的条目：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `units` | `UnitIdentity[]` | 新创建的开局、召唤或衍生单位身份 |
| `formations` | `FormationIdentity[]` | 新建编队身份 |
| `buildings` | `BuildingIdentity[]` | 新建双塔、建筑或拦截器身份 |
| `missiles` | `MissileIdentity[]` | 新发射的装置导弹身份 |
| `shields` | `ShieldIdentity[]` | 新建战场护盾身份 |
| `terrains` | `TerrainIdentity[]` | 新建动态地形身份 |
| `skills` | `SkillIdentity[]` | 新触发或分配的战场技能身份 |

约束：

- 同一对象 ID 不得在同一回合的多次 `IdentityDelta` 中以冲突的不可变字段重复声明；
- 无论生产者是否发射 `IdentityDelta`，终局 `on_finish` 交付的完整 `Identities` 仍为整场录制的唯一权威身份全集，且必须包含此前所有 `IdentityDelta` 中已声明的全部条目。

### `AbortReason`

流在未完成 `on_finish` 前中止的结构化原因：

| 变体 | 含义 |
| --- | --- |
| `Cancelled` | 调用方通过协作式取消令牌（`AtomicBool`）主动中止 |
| `EarlyStop` | 下游消费者（如流式观察器或前置条件截断）在 `on_tick` 返回 `ControlFlow::Break(())` 触发正常提前停止 |
| `Evicted` | 外部实时录制器因更高优先级请求抢占而中止当前采集 |
| `ProducerFailed(String)` | 生产者内部错误、外部宿主通信/I/O 超时、校验失败或不支持机制拒绝（战斗规则内的强制回合时限结束属于合法结算，走 `on_finish` 而非 `ProducerFailed`） |

---

## `FrameSink` 生命周期与操作契约

`FrameSink` 采用单次消费型状态机（`Ready -> Streaming -> Finished | Aborted`）。任一操作返回错误后，实例进入**毒化态（poisoned）**，后续除 `on_abort`（以及未覆写且采用默认空实现的 `on_identity_delta`）外的任何调用必须立即拒绝并返回 `Invalid` 错误；覆写了 `on_identity_delta` 的消费者及通用流校验包装器须同步拒绝已毒化实例上的 `on_identity_delta` 调用。

### 1. `on_start(&mut self, header: &FrameHeader) -> Result<()>`

- **调用时机**：整场流最先调用，且精确调用一次。
- **参数校验**：校验 `header.context` 合法、`header.game_build` 非空且与 `header.layout.game_build` 一致、`header.layout.seed` 为非零值且与 `header.context.match_seed` 一致。
- **拒绝条件**：重复调用、参数校验失败或底层资源初始化失败时返回错误并毒化实例。

### 2. `on_identity_delta(&mut self, tick: u32, delta: &IdentityDelta) -> Result<()>`（可选）

- **默认行为**：`FrameSink` trait 提供默认空操作实现（`Ok(())`），供无需增量身份、仅在 `on_finish` 消费完整 `Identities` 的离线/批量消费者使用。
- **调用时机与协议前置条件**：上游生产者与流驱动器必须保证仅在 `on_start` 之后、`on_finish` 之前且实例未毒化时调用，且 `tick` 保持非递减（`tick >= 0`，其中 `0` 表示开战部署初始化，`tick >= 1` 表示第 `tick` 帧内新产生实体；同一 `tick` 允许先于或紧随对应 `on_tick(tick, ...)` 交付），同时不得对同一实体声明相互矛盾的不可变属性。
- **拒绝条件**：覆写 `on_identity_delta` 的消费者以及通用流校验包装器在遇到未启动调用、向已毒化实例调用、`tick` 回退或同一实体不可变属性冲突时，必须返回 `Invalid` 并毒化实例。

### 3. `on_tick(&mut self, tick: u32, state: &WorldSnapshot, events: &TransitionEvents) -> Result<ControlFlow<()>>`

- **调用时机**：自入战初始帧 `tick = 0`（`S(0)`，`events` 必须为空）起按逻辑帧严格递增（`0, 1, 2, ..., N`）调用。
- **前置条件**：
  - `state` 必须已按 [`mcfr.md`](mcfr.md) 规范化排序（`state.is_canonical() == true`）且通过 `object_keys()` 唯一性校验；
  - `tick == 0` 时 `events.events` 必须为空，且 `state.projectiles`、`state.rebirths` 必须为空；
  - `events` 中全部 `ObjectRef` 必须通过引用合法性校验。
- **返回值**：
  - `Ok(ControlFlow::Continue(()))`：继续接收后续逻辑帧；
  - `Ok(ControlFlow::Break(()))`：消费者已满足停止条件，请求生产者提前结束模拟；生产者随后必须调用 `on_abort(AbortReason::EarlyStop)`（或对支持部分结果的特定观察器提取截断产出），**不得**对归档写入器调用 `on_finish` 发布不完整 `.mcfr`。
- **拒绝条件**：跳帧/乱序、`tick == 0` 携带非空事件或投射物/复活任务、未规范化快照、非法事件引用或底层 I/O 失败时返回错误并毒化实例。

### 4. `on_finish(self, identities: &Identities, settlement: &Settlement) -> Result<Self::Output>`

- **调用时机**：全部逻辑帧完成且战斗结算（含自然终局与战斗规则超时强制结算）后精确调用一次。
- **前置条件**：已接收 `T(0)` 及至少 1 个战斗推进帧（`N >= 1`）；`settlement` 通过合法性校验且其编队清单与终帧状态一致；`identities` 覆盖流中出现过的全部实体并与先前 `on_identity_delta` 保持一致。
- **返回值**：返回该 Sink 的最终产出（例如归档写入器返回 `Hashes`、纯哈希校验器返回 `Hashes`、时间轴构建器返回 `Timeline`）。
- **拒绝条件**：零帧结束、`settlement` 非法、身份交叉校验失败或原子提交失败时返回错误，且不得留下损坏或半成品输出文件。

### 5. `on_abort(self, reason: AbortReason)`

- **调用时机**：流在 `on_finish` 前因取消、提前停止、抢占或错误中止时调用（消费 `self`）。
- **语义**：清理临时文件与未提交状态，不对外发布归档或终局哈希；此操作不可失败。

---

## 生产者与消费者职责契约

### 上游生产者

| 生产者 | 必须履行的流式义务 |
| --- | --- |
| **战斗模拟器（`mechcore-simulation`）** | 每完成一逻辑帧直接按不可变引用调用 `on_tick`，不在模拟器内缓存全量历史快照；支持实时沙盘或边算边播时同步发出 `on_identity_delta`；响应 `ControlFlow::Break(())` 与外部取消令牌并走 `on_abort`。 |
| **外部实时录制器（外部宿主适配器）** | 若底层宿主的结算回调早于终帧对象收集完成到达，适配器必须在内部暂存并收敛乱序，保证严格按 `on_start -> on_tick(0..=N) -> on_finish(identities, settlement)` 顺序交付；底层外部数字 ID 到当前 `ModPack` 索引空间的映射在适配器边界完成；专属诊断探针完全位于 MCFR 容器与 `FrameSink` 之外，由外部工具写入独立旁路探针目录。 |
| **归档读取器（`McfrReader`）** | 提供 `replay_into<S: FrameSink>(&self, sink: S) -> Result<Option<S::Output>>`：按值接收 `sink`，从已落盘 `.mcfr` 依次驱动 `on_start`、逐帧 `on_tick(0..=terminal_tick)` 与 `on_finish(identities, settlement)`。正常完播返回 `Ok(Some(output))`；在 `on_finish` 之前若遇到 `ControlFlow::Break(())`，调用 `on_abort(AbortReason::EarlyStop)` 并返回 `Ok(None)`；在 `on_finish` 之前若发生归档读取或 Sink 错误，调用 `on_abort(AbortReason::ProducerFailed(...))` 并返回 `Err(e)`；一旦进入 `on_finish(self, ...)`，`sink` 所有权已移交，若 `on_finish` 自身失败由其内部自行清理未提交状态并直接返回 `Err(e)`，不再调用 `on_abort`。由此使离线录制与实时模拟对任意消费者语义完全等价。 |

### 下游消费者

| 消费者 | 职责与产出 |
| --- | --- |
| **`McfrWriter`** | 计算逐帧及终局 `Hashes`，按需将规范帧流原子写入 `.mcfr` Parquet 归档；收到 `EarlyStop` 或任意中止时删除临时文件。 |
| **`HashSink`** | 仅执行规范编码与 BLAKE3 哈希累计，零历史帧堆内存占用，产出 `Hashes`。 |
| **`TimelineBuilder`** | 单遍增量转置帧流为 [`Timeline`](../engine/timeline.md)：`on_tick` 仅按 `ObjectRef` 累积轨道与区间；离线模式下于 `on_finish` 一次性绑定 `Identities` 与 `Settlement`，实时模式下可借助 `on_identity_delta` 在帧到达时即时产出增量渲染快照。 |
| **`Observer`** | 评估声明式提前终止条件与流式统计指标，条件达成时返回 `ControlFlow::Break(())`。 |
| **`TeeSink<A, B>`** | 单次模拟扇出驱动两个 Sink（例如同时 `TimelineBuilder` 投影与 `McfrWriter` 落盘，或 `HashSink` 与逐帧比对器），正常结束时产出 `(A::Output, B::Output)`。在 `on_finish` 之前：任一子 Sink 返回错误即毒化 `TeeSink`，并在后续 `on_abort` 中清理两个子 Sink；任一子 Sink 在 `on_tick` 返回 `ControlFlow::Break(())` 时，`TeeSink` 立即向上游传播 `ControlFlow::Break(())`，随后在 `on_abort(AbortReason::EarlyStop)` 中同步中止两个子 Sink，确保两侧均不发布不完整归档。在 `on_finish(self, ...)` 阶段：`TeeSink` 先完成 `A::on_finish` 再完成 `B::on_finish`；若 `A::on_finish` 失败则先调用 `B::on_abort(AbortReason::ProducerFailed(...))` 再返回 `A` 的错误；若 `A::on_finish` 已成功提交而 `B::on_finish` 失败，`TeeSink` 返回 `B` 的错误且不回滚 `A` 已提交的产出（需避免副作用泄露的调用方应将纯内存消费者置于 `A`、文件发布型消费者置于 `B`）。 |

---

## 核心事实与非哈希扩展事件边界

- **逐帧编码保持紧凑**：`WorldSnapshot` 与 `TransitionEvents` 在帧流中维持 Q32.32 定点数与紧凑整型编码，确保高频仿真、外部实时录制与 Parquet 归档均无字符串膨胀；整型编码到 `ModPack` 语义键的解析统一由 `Identities` 与当前加载的 `CompiledCatalog` 完成。
- **非哈希扩展观测事件**：凡不满足 [`mcfr.md#入哈希准入条件`](mcfr.md#入哈希准入条件)（例如仅服务于回放视觉几何或声明式自定义状态机呈现的瞬时事件），不得改动 `hashed-content.txt` 所锁定的哈希域；当上游生产者未产生此类可选扩展事件时，下游消费者必须合法接受该流并按各自契约降级或忽略。

---

## 错误分类

`FrameSink` 操作失败统一映射到 `mechcore-mcfr::Error`，调用方据此区分责任归属：

| 类别 | 触发条件 |
| --- | --- |
| `Invalid` | 违反生命周期顺序、向已毒化 Sink 追加、跳帧、快照未规范化、非法对象引用、身份冲突或结算校验失败 |
| `Cancelled` | 生产者或消费者感知到取消令牌置位 |
| `Io` / `Storage` | 归档临时文件创建、Parquet 编码、磁盘刷盘或原子重命名失败 |

---

## 待决问题

1. **跨进程实时沙盘的帧流线路封装**：进程内零拷贝接口已由 `FrameSink` 确定；桌面端或浏览器前端在跨进程/WebSocket 边算边播场景下，应采用逐帧 JSON 增量帧还是分段二进制帧协议？
