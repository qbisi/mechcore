# 文档规范

本目录承载 `mechcore` 核心引擎的接口与格式契约（[`spec/`](spec/)）。特定商业游戏的反编译规则文档、锚点与实体术语表已迁出至独立的外部 `mechtools` 仓库，不再由本仓库维护。

## 定位与修正责任

- **`spec/`** 按主题/拥有该契约的 crate 分目录存放（`modpack/`、`mode/`、`document/`、`engine/`、`mcfr/`、`mechcore/`、`simulation/`），定义面向核心消费者的 `ModPack` 与文档格式、接口契约与模拟器架构不变量。
- 当代码行为与 `spec/` 契约冲突时，以契约为准修正代码，或经显式评审同步更新契约。
- 通用契约按格式、接口与架构分工。具体模式的定价、发牌、动作目录和结算规则在包内 `modes/<mode>/mode.md` 维护。实施计划和阶段目标不写入契约。
- `spec/` 不得包含反编译证据、文件哈希、特定商业游戏五段式版本号或对齐工具命令。

## 语言

- `docs/spec/` 使用简体中文。
- 代码标识符、YAML 字段名、动作类型及实体英文蛇形文档名（`snake_case`）在行内代码或表格中保持原拼写。

## `docs/spec/` 的共享骨架

每篇契约文档必须包含首尾两节：

- **第一节必须是 `## 范围`**：说明本契约定义什么、刻意不定义什么，以及与相邻契约的职责边界。
- **最后一节必须是 `## 待决问题`**：仅记录尚未拍板的设计决策，每项陈述为明确问题；无待决项时写“无。”而非省略该节。未完成的开发任务不写入此处，而归入 PR 或 Issue（见 [CONTRIBUTING.md](../.github/CONTRIBUTING.md)）。

契约文档禁止包含：实现进度（Status）章节、语料计数或通过率、反编译证据/文件哈希，以及历史设计演变过程。

### 三类契约

| 类型 | 文档 | 必备内容 |
| --- | --- | --- |
| 文档格式 | [pack](spec/modpack/pack.md)、[perks](spec/modpack/perks.md)、[fsm](spec/modpack/fsm.md)、[unit](spec/modpack/unit.md)、[skills](spec/modpack/skills.md)、[layout](spec/document/layout.md)、[fight](spec/document/fight.md)、[state](spec/document/state.md)、[match](spec/document/match.md)、[action](spec/document/action.md)、[mcfr](spec/mcfr/mcfr.md)、[timeline](spec/engine/timeline.md) | 完整字段形态、`规范形式`、`排除字段` |
| 接口契约 | [Starlark](spec/mode/starlark.md)、[stream](spec/mcfr/stream.md)、[engine](spec/engine/engine.md)、[cli](spec/mechcore/cli.md)、[rpc](spec/mechcore/rpc.md)、[solve](spec/mechcore/solve.md)、[arena](spec/mechcore/arena.md)、[migrate](spec/mechcore/migrate.md) | 每个操作的参数、返回值、拒绝条件与错误分类 |
| 架构契约 | [architecture](spec/simulation/architecture.md)、[模式](spec/mode/mode.md) | 确定性不变量、保真边界 |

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
- 无多余五段式版本钉扎；
- 当可选对齐目录（`packs/mechabellum/`）存在时，同步校验游戏包的 `ModPack` v3 结构与清单（在剥离商业包的纯核心导出中自动跳过并汇报）。
