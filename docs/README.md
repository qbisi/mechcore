# 文档规范

本目录包含三类文档，各自有不同的权威来源与维护责任；当文档与现实冲突时，由文档所属目录决定应当改文档还是改代码：

| 目录 | 负责对象 | 发生偏差时的修正方式 |
| --- | --- | --- |
| `spec/` | 读者与消费者 | 代码有误，修改代码以符合契约 |
| `rules/` | 目标游戏构建（`GAME_VERSION`） | 文档过时，结合反编译或实机重测更新文档 |
| `terminology/` | 全仓中英文术语与实体名称表 | 术语表是唯一事实源，与 `catalogs/` 保持一致 |

- **`spec/`** 按拥有该契约的 crate 分目录存放（`document/`、`engine/`、`mcfr/`、`mechcore/`、`simulation/`），定义面向消费者的数据格式、接口契约与模拟器架构不变量；不含反编译证据、文件哈希与具体游戏构建的维护命令（后者归 [mechcore-tools/docs/cli.md](../mechcore-tools/docs/cli.md)）。
- **`rules/`** 记录目标游戏构建的实证机制，仅承担两项核心职责：
  1. **人类与 Agent 可通读的精炼游戏规则参考手册**；
  2. **版本升级的变更预警雷达**（通过 `## 锚点` 供 `mct decomp rules-anchors` 自动监测底层变更）。
- **`terminology/`** 统一承载人工术语表（`game.md`、`mechcore.md`）以及全部由 `catalogs/` 自动生成的实体名称表（`<!-- names: <kind> -->`）。`docs/rules/` 中不得重复生成名称表。

## 语言

- `docs/spec/` 与新整理/重写的 `docs/rules/` 均使用简体中文；过渡期内尚未重写的既有 `docs/rules/` 文档保留英文，随分批核验逐步收敛到中文。
- 中文行文中的概念名称遵循 [`terminology/`](terminology/README.md)。
- 代码标识符、YAML 字段名、动作类型及游戏官方实体英文名/蛇形文档名（`snake_case`）在行内代码或表格中保持原拼写。

## `docs/rules/` 的定位与治理准则

规则文档直接面向人类阅读与版本升级核验，遵循以下五条准则：

1. **篇幅受控、便于通读**：单篇规则文档目标控制在 **100–400 行**；超过约 500 行时按稳定机制域拆分，不再向单篇巨型文档末尾无限追加。
2. **只写机制与边界，不抄数值与调用链**：具体数值留在 [`catalogs/`](../catalogs/README.md)，底层函数体细节按需用 `mct decomp zword decompile` 查阅；正文只陈述**规则语义、生效条件、优先级与明确不覆盖的边界**。
3. **与 `tests/` 解耦**：`docs/rules/` **不维护 `tests/` fixture 逐文件清单**（不再编写或校验 `### Recorded` 路径列表）。行为回归由 `tests/` 全量 CI 守护，底层实现漂移由 `mct decomp rules-anchors` 守护。
4. **名称表唯一事实源**：`docs/rules/` 禁止嵌入 `<!-- names: ... -->` 生成表格，一律链接至 [`terminology/`](terminology/README.md)。
5. **不写版本号与本地路径**：全仓只在 [`GAME_VERSION`](../GAME_VERSION) 与 `catalogs/meta.json` 中记录五段式游戏版本号；规则文档禁止引用未追踪的 `work/` 路径或跨构建漂移的资产 `path_id`。

### 证据门禁（机制 vs 数值）

- **机制门禁**：规则必须闭合于目标构建的反编译实现（分支、状态转移、公式、调用链）。仅靠回放轨迹一致无法证明未触发分支，也不能独立敲定常量。
- **数值门禁**：进入代码的每个常量（半径、阈值、间隔、优先级、时间窗）必须追溯到反编译代码、导出配置表或 Adapter 运行时观测字段之一；无出处的猜测不得写入规则或代码。
- 避免将三类内容混入规则文档：模拟器自身通过率或统计计数、单次录制的偶然 tick 流水账、以及置信度/评审状态标签（这些属于提交历史而非规则本身）。

### 尾部结构：`## 锚点` 与 `## 未确立`

每篇新格式规则文档以 **`## 锚点`** 结尾（其后可接可选的 **`## 未确立`**），不再重复抄写整段调用链散文：

- **`## 锚点`**：每条 `- ...` 列出一条核心机制主题及其依赖的最关键原生 `` `Class.member` `` 符号（嵌套类写作 `Outer.Inner.member`，显式接口成员保留完整声明名，省略泛型 arity）。
- **`## 未确立`**（可选）：仅列出尚未闭合或刻意未覆盖的边界；没有未确立项时直接省略该节。

`mct decomp rules-anchors` 负责校验所有锚点在当前 `GAME_VERSION` 的 `dump.cs` 中真实存在；版本升级时 `mct decomp rules-anchors --since <旧版本>` 会对比声明与规范化 arm64 指令流，精确报告发生变动的条目。

> 过渡期说明：尚未完成中文化重写的旧英文规则文档仍允许临时保留 `## Evidence`（子节为 `### Recorded`、`### Replayed`、`### Read`、`### Not established` 的子集，不再强制绑定 `tests/` 路径），并在分批结合反编译重写时统一迁移至 `## 锚点` + `## 未确立`。

## `docs/spec/` 的共享骨架

每篇契约文档必须包含首尾两节：

- **第一节必须是 `## 范围`**：说明本契约定义什么、刻意不定义什么，以及与相邻契约的职责边界。
- **最后一节必须是 `## 待决问题`**：仅记录尚未拍板的设计决策，每项陈述为明确问题；无待决项时写“无。”而非省略该节。未完成的开发任务不写入此处，而归入 PR 或 Issue（见 [CONTRIBUTING.md](../.github/CONTRIBUTING.md)）。

契约文档禁止包含：实现进度（Status）章节、语料计数或通过率、反编译证据/文件哈希，以及历史设计演变过程。

### 三类契约

| 类型 | 文档 | 必备内容 |
| --- | --- | --- |
| 文档格式 | [layout](spec/document/layout.md)、[fight](spec/document/fight.md)、[state](spec/document/state.md)、[match](spec/document/match.md)、[action](spec/document/action.md)、[mcfr](spec/mcfr/mcfr.md)、[timeline](spec/engine/timeline.md)、[unit-rules](spec/simulation/unit-rules.md) | 完整字段形态、`规范形式`、`排除字段` |
| 接口契约 | [engine](spec/engine/engine.md)、[cli](spec/mechcore/cli.md)、[rpc](spec/mechcore/rpc.md)、[solve](spec/mechcore/solve.md)、[arena](spec/mechcore/arena.md)、[migrate](spec/mechcore/migrate.md) | 每个操作的参数、返回值、拒绝条件与错误分类 |
| 架构契约 | [architecture](spec/simulation/architecture.md) | 确定性不变量、保真边界 |

必备章节可显式委派给拥有它的相邻契约并标明出处，但不得静默缺失。

### 区分“边界”与“进度”

边界是契约属性（在契约变更前恒成立，写入 `## 范围`）；进度是代码在某一刻的状态（随时过时，由代码与拒绝报错表达，不写入文档）。判断方法：删去“目前 / 尚未 / 仍 / 暂未实现”后改写为一般现在时——仍成立的是边界，坍缩为空话的是进度。

## 自动化检查

提交文档变更前从仓库根目录运行：

```bash
python3 scripts/check/check-docs.py
```

脚本自动校验：

- 全仓相对链接与 `#anchor` 有效；
- 所有目录说明文件一律大写拼写为 `README.md`；
- 无意外重复的长段落；
- `docs/terminology/` 的生成名称表与 `catalogs/` 一致，且 `docs/rules/` 不含重复名称表；
- `catalogs/` 分片与 `GAME_VERSION` 单一版本钉扎保持一致；
- `docs/rules/` 的 `## 锚点`（及过渡期 `### Read`）格式合法、均含 `` `Class.member` `` 符号且不引用 `work/` 或 `path_id`。

机器检查无法判断语义是否真实准确；对游戏行为的准确性核验仍依赖 `mct decomp rules-anchors` 与人工审阅。
