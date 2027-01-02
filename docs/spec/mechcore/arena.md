# 对战调度规范（Arena）

## 范围

本契约定义 `mechcore arena` 命名空间（`arena new` 与 `arena load`）：作为连续的 `solve` 问题分发者，在内存中驱动两名常驻 Bot 进程完成一场标准 1v1 对局，并在对局终结后向标准输出写出最终规范对局文档（`kind: match`）。

与兄弟契约的分工：

- [`rpc.md`](rpc.md) 定义底层双向 JSON-RPC 2.0 传输帧、无状态引擎反向方法（`rules`、`convert`、`act`、`simulate`）、单请求取消（`$/cancel`）与 JSON-RPC 错误码。
- [`solve.md`](solve.md)：定义 Bot 子进程模型、进程组清理、`initialize` 握手、纯 JSON 完整展开态 `problem` 结构、`solve` 请求/响应契约及 `--log` 线路日志格式；
- [`match.md`](../document/match.md)、[`state.md`](../document/state.md) 与 [`action.md`](../document/action.md)：定义对局多段 YAML 流、回合间结算、规范形式与终局 `result` 段；
- [`cli.md`](cli.md)：定义通用错误对象、退出码与其余命令表面。

明确不在本契约范围内的内容：

- `mechcore arena` 全程在内存推进对局，不读取（`arena load` 除外，且仅只读）也不修改源对局文件，也不落盘任何试算或官方战斗的 MCFR 录制文件；
- `mechcore arena` 不提供面向 Bot 的独立 `commit` 方法；双方每回合的决策提交统一由 [`solve.md`](solve.md#求解请求与响应solve) 的 `solve` Response 承载。

---

## 命令行入口

```sh
mechcore arena new --bot blue='<command>' --bot red='<command>' \
  [--seed <i32>] [--map <slug>] [--options <file.yaml>] \
  [--timeout <seconds>] [--parallel <n>] [--log <file.jsonl>]

mechcore arena load <match.yaml> [--round <n>] --bot blue='<command>' --bot red='<command>' \
  [--timeout <seconds>] [--parallel <n>] [--log <file.jsonl>]
```

### 1. 子命令专属参数

- **`arena new`**（新开对局）：
  - `--seed <i32>`：可选正整数对局种子（`<= 0` 按 `refused` 拒绝）；省略时随机抽取正整数种子，固定种子确定性地复现地图抽签、开局发牌与双方玩家种子；
  - `--map <slug>` 选择物理地图。省略时由模式依据种子和可用地图决定，保存选中的 `map`。
  - `--options <file.yaml>` 以映射提供模式创建参数。模式校验键、值和组合并将生效配置写入对局。

- **`arena load`**（从既有对局续跑）：
  - `<match.yaml>`：必填，只读加载既有 `kind: match` 文档（非 `match` 文档按 `refused` 拒绝）；
  - `--round <n>`：可选整数，默认 `0`。保留第 `n` 回合之前的所有历史回合与第 `n` 回合开局态，并从第 `n` 回合起由两名新 Bot 接管双方决策（支持从截断对局流内任意可玩检查点起步）。目标回合不存在或该检查点已由模式判终时按 `refused` 拒绝；
  - 只使用文档的地图、种子、模式配置和随机断点。续跑不接受新建参数。
  - 产出对局头写入两方新 Bot 在 `initialize` 中上报的 `name`，并清除源文档中历史玩家的 `elo_score`。

### 2. 公共选项与输出

- `--bot <slot>=<command>` 可重复，按首个 `=` 分隔。对模式要求的每个外部席位恰好绑定一个非空 Shell 命令，经 `sh -c` 启动独立常驻进程。缺少、重复、未知或多余绑定在启动子进程前拒绝。
- `--timeout <seconds>`：每方单次 `initialize` 或单回合 `solve` 的墙上时钟秒数上限（含反向 RPC 耗时），默认 `30.0`，`0` 表示不限时（在线上映射为 `limits.timeout: null`）；
- `--parallel <n>` 限制反向 `convert`、`act` 与 `simulate` 共享的并发计算槽位数，默认逻辑 CPU 核心数（无法获取时为 `1`）。`rules` 不占用计算槽位。
- `--log <file.jsonl>`：可选新文件路径，按时间顺序交叉记录蓝红双方全对局线路日志；
- **标准输出**：对局正常终结后，以退出码 `0` 在 `stdout` 输出最终规范紧凑形式的完整 `match` 文档（含 `source: simulator` 与终局 `result` 段，符合 [match.md](../document/match.md#规范形式)）；Bot 与引擎诊断信息全部留在 `stderr`。

---

## 连续问题分发与对局调度

`mechcore arena` 按以下确定性流程运行一场对局：

1. **构建初始对局态**：按 `arena new` 或 `arena load` 在内存中初始化对局状态（含历史前缀与当前回合开局态）。
2. **启动并握手双方 Bot**：
   - 按 [solve.md](solve.md#进程模型与生命周期) 启动蓝方、红方两个独立进程组的常驻子进程；
   - 依次对蓝方、红方发起 [`initialize`](solve.md#会话握手initialize) 握手，收集双方 `name` 写入对局头。
3. **回合循环（连续 `solve` 分发）**：当对局尚未终结时重复以下步骤：
   - **构造不可变问题**：以当前回合开局态构建一份中立的完整展开态 [`problem`](solve.md#问题表达problem)（包含展开态模式数据的 `state`、前序已完成回合 `history` 以及指向当回合内存中只读 `Game` 的不可变 `ref`）；
   - **按模式给出的席位顺序串行求解**（Standard 为 `blue`、`red`）
     1. 向蓝方发送 `solve` 请求（`slot: "blue"`）并挂载反向 [`rpc.md`](rpc.md) 服务（此时红方进程保持存活并在 `stdin` 上空闲等待）；收到蓝方响应或超时后，立即取消蓝方在途反向试算并执行裁决；
     2. 提交后若模式要求停止收集，则跳过剩余席位，按[动作契约](../document/action.md)记录空列表，免除未请求席位的末检。
     3. 否则以同一份 `problem` 向红方发送 `solve` 请求（`slot: "red"`）并执行同等反向服务与裁决；
   - **官方结算与推进**：释放本回合 `problem.ref`；由[模式](../mode/mode.md#回合与结算)决定是否进入战斗。需要战斗时将双方合法动作投影为布局并由模拟器执行，随后按模式结果推进至下一开局态或写入终局 `result`。
4. **收尾与输出**：向蓝红双方依次关闭 `stdin`（发送 EOF）并执行最多 2 秒优雅等待与超时进程组 `SIGKILL` 清理，最后将完整规范 `match` 文档写至 `stdout`。

---

## 裁决与错误分类

Bot 可用反向 `act` 校验候选序列。宿主取消超时请求并记录错误，模式决定超时或非法回答的替代动作。替代动作须通过普通提交校验。通信或进程故障不进入模式裁决。

| 场景 | 发生阶段 | `arena` 裁决行为 | 退出码与输出 |
| --- | --- | --- | --- |
| Bot 返回合法 `result.actions` | 任意回合 | 采纳该序列并继续调度 | 继续对局 |
| 超时或非法回答，模式给出合法替代动作 | 求解 | 保留原始日志并告警，提交替代动作 | 按正常流程继续或结算 |
| 超时或非法回答，模式无裁决或替代动作无效 | 求解 | 中止并清理进程 | `5`（`failed`），`stdout` 为空 |

| 子进程启动失败、`initialize` 失败/超时/非法名称、Bot 进程崩溃或提前 EOF、畸形 JSON/非 UTF-8/协议错误、Bot 返回 JSON-RPC `error` | 任意阶段 | 中止对局并向双方进程组发送 `SIGKILL` | `5`（`failed`）；`stderr` 输出错误对象，`stdout` 为空 |
| 官方战斗结算被模拟器拒绝（未建模机制） | 回合结算 | 中止对局并报告未解原因与 `sites` | `5`（`failed`）；`stderr` 输出错误对象，`stdout` 为空 |
| 未知子命令（非 `new`/`load`）、`--bot` 绑定错误、非法 `--timeout`/`--parallel` | 启动解析 | 拒绝启动 | `2`（`usage`）；`stderr` 输出错误对象，`stdout` 为空 |
| 非正数 `--seed`、未知地图、模式拒绝选项、`arena load` 输入非 `match`、目标回合不存在或已终局 | 启动校验 | 拒绝启动 | `3`（`refused`）；`stderr` 输出错误对象，`stdout` 为空 |

---

## 线路日志（`--log`）

`arena` 复用 [`solve.md`](solve.md#校验错误分类与线路日志--log) 定义的 JSON Lines 日志格式，将蓝红双方在 `initialize` 及各回合 `solve`（含全部反向请求、响应与 `$/cancel` 通知）的收发记录按真实发生时序交叉写入同一文件。

日志与对局文档的职责分工：

- Bot 在 `solve` 响应中附带的 `result.meta` 完整保留于 `--log`，永不写入 `stdout` 的 `match` 文档；
- 裁决时保留原始响应，输出的对局只记录校验通过的有效动作。

---

## 待决问题

1. **双边并行求解调度**：当前规范规定每回合按蓝方优先、红方其次的顺序串行分发 `solve` 请求，使思考方独占全部 `--parallel` 计算槽位且计时互不干扰；未来在独立算力预算场景下是否开放同回合双边并行 `solve` 模式尚未决定。
