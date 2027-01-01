# 帧流与消费者接口契约（FrameStream / FrameSink / AnnotatedFrameSink）

## 范围

本契约定义单回合战斗逐帧事实在任意生产者（战斗模拟器、外部实时录制器或归档读取器）与任意消费者（归档写入器、纯哈希校验器、时间轴投影器、流式观察器或实时沙盘渲染端）之间传输的统一流式接口，由零内部依赖的叶级 crate **`mechcore-frame`** 拥有（`mechcore-mcfr` 重导出全部核心帧类型）：

- 核心稳定帧契约：`TickFrame`（`{ tick, state: WorldSnapshot, events: TransitionEvents }`）、流头部元数据（`FrameHeader`）、增量实体身份通知（`IdentityDelta`）、中止原因（`AbortReason`）与 `FrameSink` / `TeeSink` 生命周期；
- 可演进单帧执行注解契约：`TickAnnotations`、`AnnotatedTick<'a>` 与 `AnnotatedFrameSink` / `IgnoreAnnotations<S>` / `AnnotatedTeeSink<A, B>`；
- 生产者规范化前置条件、乱序结算收敛义务、失败毒化（poisoning）语义、提前终止（`EarlyStop`）约束，以及注解开关对核心帧哈希的**透明性不变式**。

与兄弟契约的分工：

- [`mcfr.md`](mcfr.md)：定义 `WorldSnapshot`、`TransitionEvents`、`Identities`、`Settlement` 的完整 Schema、ZIP64 + Parquet 物理归档封装、BLAKE3 内容哈希与入哈希准入条件（`mechcore-mcfr` 仅持久化 `TickFrame`，不依赖 `mechcore-simulation` 且不持久化 `TickAnnotations`）；
- [`timeline.md`](../engine/timeline.md)：定义消费 `AnnotatedFrameSink` 的 `TimelineBuilder` 投影语义与 v3 输出格式；
- [`engine.md`](../engine/engine.md)：定义面向宿主的 Rust 门面入口、取消令牌与会话编排；
- [`pack.md`](../modpack/pack.md)：定义运行时 `ModPack` 数据包与规则指纹（`fingerprint`）。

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
| `context` | `DurableContext` | 是 | 逻辑步长、战斗回合号与非零 `match_seed` 等持久化上下文，须通过 [`mcfr.md`](mcfr.md) 合法性校验 |

`Layout` 不再内嵌于 `FrameHeader`（从而使 `mechcore-frame` 保持零内部 workspace 依赖）；需要持久化或投影 `Layout` 的具体 Sink（如 `McfrWriter::for_archive`、`TimelineBuilder::new`）在构造时显式注入。

### `TickFrame` 与 `TickAnnotations`

- **`TickFrame = { tick: u32, state: WorldSnapshot, events: TransitionEvents }`**：单逻辑帧的权威规范世界状态与离散迁移事件，参与 MCFR 持久化与内容哈希。
- **`TickAnnotations`（`mechcore_frame::annotations`）**：模拟器在当帧已经确定的补充执行语义（绝不维护跨帧区间状态，不参与世界状态 Hash，也不随 MCFR 核心录制持久化）：
  - `terminal: bool` 标记自然结束或达到时间上限的最后一帧，提前停止不产生终帧；
  - `missile_launches: Vec<MissileIdentity>` 标记当帧发射的装置导弹，包括发射当帧已移除的弹体；
  - `unit_skills: Vec<UnitSkillBinding>`（`S(0)`、动态召唤或侧翼落地时的权威运行时技能槽位绑定）；
  - `locomotion: Vec<LocomotionAnnotation>`（`Started` / `DurationUpdated` / `Ended`，即时记录运动过渡开始、倍率缩放与结束/中断）；
  - `behavior_states: Vec<BehaviorStateAnnotation>`（多态声明式行为状态机 `states.len() > 1` 的即时入态与可选 `timer_ticks`）；
  - `sweeps: Vec<SweepAnnotation>`（扫射准备完成时的权威走廊几何与时长）；
  - `death_detonations: Vec<DeathDetonationAnnotation>`（延迟自爆/亡语爆炸执行时的权威爆炸半径）；
  - `preemptions: Vec<PreemptionAnnotation>`（永久抢占生效时的权威槽位与标称过渡帧数）。
- **`AnnotatedTick<'a> = { frame: &'a TickFrame, annotations: &'a TickAnnotations }`**：零拷贝借用组合，由 `AnnotatedFrameSink::on_tick` 消费。
- **动态重编号一致性**：`UnitNumbering::apply_annotations(&mut annotations)` 与 `UnitNumbering::apply(&mut state, &mut events)` 同步执行，保证注解中的 `unit_id` 与当帧规范化后的 `WorldSnapshot` 完全一致。
- **透明性不变式**：启用与关闭注解采集对 RNG 消耗、实体编号、`TickFrame` 序列与 `Settlement` 必须 100% 透明（`simulate(Frames).core_hash == simulate(AnnotatedFrames).core_hash`），且纯 `FrameSink` 热路径（`simulate_into` / `simulate_into_pipelined`）不分配 `TickAnnotations`。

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
- **参数校验**：校验 `header.context` 合法（含非零 `match_seed`）、`header.game_build` 非空。
- **拒绝条件**：重复调用、参数校验失败或底层资源初始化失败时返回错误并毒化实例。

### 2. `on_identity_delta(&mut self, tick: u32, delta: &IdentityDelta) -> Result<()>`（可选）

- **默认行为**：`FrameSink` 与 `AnnotatedFrameSink` trait 均提供默认空操作实现（`Ok(())`），供无需增量身份、仅在 `on_finish` 消费完整 `Identities` 的离线/批量消费者使用。
- **调用时机与协议前置条件**：上游生产者与流驱动器必须保证仅在 `on_start` 之后、`on_finish` 之前且实例未毒化时调用，且 `tick` 保持非递减（`tick >= 0`，其中 `0` 表示开战部署初始化，`tick >= 1` 表示第 `tick` 帧内新产生实体；同一 `tick` 允许先于或紧随对应 `on_tick` 交付），同时不得对同一实体声明相互矛盾的不可变属性。
- **拒绝条件**：覆写 `on_identity_delta` 的消费者以及通用流校验包装器在遇到未启动调用、向已毒化实例调用、`tick` 回退或同一实体不可变属性冲突时，必须返回 `Invalid` 并毒化实例。

### 3. `on_tick(&mut self, frame: &TickFrame) -> Result<ControlFlow<()>>`（`AnnotatedFrameSink` 接收 `AnnotatedTick<'_>`）

- **调用时机**：自入战初始帧 `frame.tick = 0`（`S(0)`，`frame.events` 必须为空）起按逻辑帧严格递增（`0, 1, 2, ..., N`）调用。
- **前置条件**：
  - `frame.state` 必须已按 [`mcfr.md`](mcfr.md) 规范化排序（`frame.state.is_canonical() == true`）且通过 `object_keys()` 唯一性校验；
  - `frame.tick == 0` 时 `frame.events.events` 必须为空，且 `frame.state.projectiles`、`frame.state.rebirths` 必须为空；
  - `frame.events` 中全部 `ObjectRef` 必须通过引用合法性校验。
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
| **`HashSink`** | 由 `mechcore-frame` 提供，与归档写入器共用 `hash::TrajectoryHasher`。按 `HASH_PROFILE` 规范编码并累计 BLAKE3 逐帧摘要，不保留历史快照，结算时产出 `Hashes`。 |
| **`FightSink`** | 引擎内部消费注解帧流，使用 `HashSink` 计算轨迹哈希，仅复制首尾快照，按需累计实体统计并产出 `SettlementEvidence`。 |
| **`TimelineBuilder`** | 实现 `AnnotatedFrameSink`，单遍增量消费来自实时模拟器的 `AnnotatedTick<'_>` 并投影为 [`Timeline`](../engine/timeline.md) v3（不再实现纯 `FrameSink`，编译期禁止从离线 `.mcfr` 录制逆推时间轴）；`on_tick` 直接消费 6 类 `TickAnnotations` 与 `TickFrame`，`on_finish` 一次性绑定 `Identities` 与 `Settlement`。 |
| **`Observer`** | 评估声明式提前终止条件与流式统计指标，条件达成时返回 `ControlFlow::Break(())`。 |
| **`TeeSink<A, B>` / `AnnotatedTeeSink<A, B>`** | 单次模拟扇出驱动两个 Sink（例如 `AnnotatedTeeSink<IgnoreAnnotations<McfrWriter>, TimelineBuilder>` 同时落盘 MCFR 与投影时间轴，或 `TeeSink<HashSink, CompareSink>`）。在 `on_finish` 之前：任一子 Sink 返回错误即毒化扇出器，并在后续 `on_abort` 中清理两个子 Sink；任一子 Sink 在 `on_tick` 返回 `ControlFlow::Break(())` 时立即向上游传播并在 `on_abort(AbortReason::EarlyStop)` 中同步中止两个子 Sink。在 `on_finish(self, ...)` 阶段：先完成 `A::on_finish` 再完成 `B::on_finish`；若 `A` 失败则先中止 `B` 再返回错误。 |

---

## 核心事实与非哈希扩展事件边界

- **逐帧编码保持紧凑**：`WorldSnapshot` 与 `TransitionEvents` 在帧流中维持 Q32.32 定点数与紧凑整型编码，确保高频仿真、外部实时录制与 Parquet 归档均无字符串膨胀；整型编码到 `ModPack` 语义键的解析统一由 `Identities` 与当前加载的 `CompiledRules` 完成。
- **非哈希扩展观测事件**：凡不满足 [`mcfr.md#入哈希准入条件`](mcfr.md#入哈希准入条件)（例如仅服务于回放视觉几何或声明式自定义状态机呈现的瞬时事件），不得改动 `hashed-content.txt` 所锁定的哈希域；当上游生产者未产生此类可选扩展事件时，下游消费者必须合法接受该流并按各自契约降级或忽略。

---

## 错误分类

`FrameSink` 与 `AnnotatedFrameSink` 操作失败统一映射到 `mechcore_frame::Error`，调用方据此区分责任归属：

| 类别 | 触发条件 |
| --- | --- |
| `Invalid` | 违反生命周期顺序、向已毒化 Sink 追加、跳帧、快照未规范化、非法对象引用、身份冲突或结算校验失败 |
| `Cancelled` | 生产者或消费者感知到取消令牌置位 |
| `Io` / `Storage` | 归档临时文件创建、Parquet 编码、磁盘刷盘或原子重命名失败 |

---

## 待决问题

1. **跨进程实时沙盘的帧流线路封装**：进程内零拷贝接口已由 `FrameSink` 确定；桌面端或浏览器前端在跨进程/WebSocket 边算边播场景下，应采用逐帧 JSON 增量帧还是分段二进制帧协议？
