# Mechcore 命令行规范（CLI）

## 范围

本契约定义 `mechcore` 可执行文件的命令行表面：它面向文件提供的所有动词、每项操作的输入与输出、结果写出的格式以及退出码的含义。

各操作背后的规则与静态目录结构不归本文档定义。数据包容器与目录分片见 [pack.md](../modpack/pack.md)，单条决策对局面的影响见[决策段规范](../document/action.md)与[状态规范](../document/state.md)，布局结构见 [layout.md](../document/layout.md)，无状态 JSON-RPC 引擎协议见 [rpc.md](rpc.md)，单题 Bot 求解见 [solve.md](solve.md)，连续对战调度见 [arena.md](arena.md)，跨版本文档迁移见 [migrate.md](migrate.md)。本文档只规定各项操作如何调用以及返回何种结果。

本二进制执行的对局均指文档定义的标准 1v1 对局，遵循运行时显式加载的 [ModPack 数据包](../modpack/pack.md) 与模拟器规则。

对局文档头文件始终以 `build` 记录规则包兼容构建版本；布局与战斗文档仅在其版本不同于活跃数据包声明的 `compat_build`（缺省为 `pack.version`）时写出 `game_build`。每个数据包在 `rules/`（或单文件 `rules_file`）下提供目标构建的静态规则树（含 `modes/<mode>/reinforcements.yaml` 中标记 `retired: true` 的退役增援卡），并可在 `compat/` 下附带历史实体别名表（`compat/aliases.yaml`）与原生数字 ID 兼容映射表（`compat/native_ids.yaml`）。严格模式命令（`verify`、`rpc`、`solve`、`arena`）仅接受当前数据包的兼容构建版本（或省略构建号）；`format` 对旧构建文档仅做纯语法规范化而不改写其 `build` 或实体名称；`migrate` 对旧构建的 `layout` 与 `match` 文档执行纯静态版本迁移而不运行战斗模拟（[migrate.md](migrate.md)）；`convert` 在接收到旧构建输入时透明应用同一套静态迁移投影（包括为重放决策补齐回合开局补给差额，以及对旧版 `fight` 文档投影起始布局）。启用可选 `convert` 特性时，外部回放导入导出统一以当前数据包的 `compat_build`（缺省为 `pack.version`）为目标构建。

本二进制不包含匹配系统、账号体系或持久化对局协调状态：双人对局在 [`arena`](#arena) 中于内存内运行，或由外部工具经由 [`rpc`](#rpc) 驱动。

## 命令形态

```sh
mechcore [--profile <target>] <verb> <file>... [--options]
mechcore [--profile <target>] <namespace> <verb> [operands] [--options]
mechcore help [command [subcommand]]
mechcore --version
```

**帮助、版本与选项语法约定。**

- `-h` / `--help` 在任意命令层级均可使用（无需加载数据包），`mechcore help [command [subcommand]]` 提供同等的分层帮助，均写往标准输出并以退出码 `0` 结束；`-V` / `--version` 输出版本号与已启用的 Cargo 构建特性并退出 `0`。
- 长选项同时支持 `--opt value` 与 `--opt=value` 两种写法，并支持 `--` 终结选项解析（其后所有参数均视为位置操作数）。

**声明式数据包配置选项（`--profile`、`MECHCORE_PROFILE` 与激活配置）。** 全局选项 `--profile <target>` 指定要加载的 [ModPack](../modpack/pack.md#声明式-profile-与逻辑引用解析规则) 配置栈，可出现在命令行选项区的任意位置（动词之前或之后）。生效优先级依次为：

1. 命令行 `--profile <target>`；
2. 环境变量 `MECHCORE_PROFILE`；
3. 本地 Pack Store 中通过 `mechcore pack profile use <name>` 设定的默认激活配置（`<pack_home>/active-profile`）。

`<target>` 统一接受：声明式 Profile JSON 文件（含 `base` 与有序 `overlays`）、Pack Store 中已保存的命名 Profile、本地数据包目录、`.mpack` 归档，或已安装的逻辑基础包引用 `<id>[@<version>]`。

- **依赖目录的命令严格要求有效配置**：`verify`、`convert`、`format`、`migrate`、`arena`、`rpc`、`solve`，以及比较 YAML（`layout` / `fight`）时的 `diff`，必须能按上述优先级解析出有效配置；缺省或本地 Pack Store 未命中时不隐式扫描当前工作目录也不隐式联网下载，直接返回 `usage` 错误（退出码 `2`）。
- **包管理与自包含 MCFR 命令可免配置运行**：`pack` 命名空间与仅操作 `.mcfr` 录制档案的 `diff`、`query` 在未配置 Profile 时照常运行；若已配置 Profile，`diff` / `query` 也会绑定该配置加载录制。
- **子进程透传**：`arena` 与 `solve` 会自动向启动的 Bot 子进程环境注入解析后的 `MECHCORE_PROFILE` 路径（保留完整基础包与叠层组合）。
- **其他环境变量**：`MECHCORE_PACK_HOME` 覆写本地 Pack Store 根目录，`MECHCORE_PACK_SOURCES` 注入临时只读源（`name=url,...`），`MECHCORE_QUERY_CACHE` 指定 `query` 的 SQLite 缓存目录。

四条规则决定命令属于哪一种形态及其语义：

**只有状态生命周期跨越单次操作的功能才设立命名空间。** `arena` 命名空间负责管理双方 Bot 进程及内存中的整场对局；`pack` 命名空间负责管理本地 Pack Store、打包 `.mpack` 与配置静态包源。

**面向文件的操作均为顶层动词，且同一动词对其接受的所有文档类型保持统一语义。** 文档类型始终依据内容本身识别，绝不依据参数标志或文件扩展名猜测；若向某个动词传入其不支持的类型，命令必须拒绝并在原因中指明该类型。各类型的识别方式及动词支持矩阵见[文档类型与动词](#文档类型与动词)。

**`convert <in> --to <kind> [<out>]` 从输入派生另一种类型的文档。** `--to` 为必填选项。每对输入与目标类型的组合分别对应三类语义之一：**投影（projection）**，提取输入的子集；**转码（transcode）**，将输入编码为另一格式或拒绝目标格式无法承载的内容；**计算（computation）**，通过模拟器执行战斗以推导出输入本身不包含的事实。省略 `<out>` 时，转换为 `layout` 或 `fight` 会将文档写出到标准输出，通过模拟器计算 `mcfr` 则直接输出模拟结果而不落盘保存录制文件。转换为 `match` 或可选外部二进制回放必须提供 `<out>`。

`rpc` 独立于上述两类形态，因为它的作用对象是无状态 JSON-RPC 服务而非文件或命名空间。`solve` 是面向 `match` 或独立 `state` 文档的顶层动词，通过共享的双向 RPC 协议调用 Bot 进程（[solve.md](solve.md)）。

## 文档类型与动词

| 类型 | 识别依据 |
| --- | --- |
| `layout` | 首段声明 `kind: layout` 的 YAML 文档 |
| `fight` | 声明 `kind: fight` 的 YAML 文档 |
| `match` | 首段声明 `kind: match` 的 YAML 多段流 |
| `state` | 声明 `kind: state` 的 YAML 文档 |
| `action` | 声明 `kind: action` 的 YAML 文档 |
| `mcfr` | [MCFR](../mcfr/mcfr.md) 档案开头的 ZIP 本地文件头 |
| 外部回放（可选 `convert` 特性） | 符合可选 `convert` 模块支持的外部二进制回放魔数头 |

未声明 `kind` 或声明了本二进制不支持类型的 YAML 文档一律拒绝，不做猜测。

| 类型 | `verify` | `convert --to` | `diff` | `query` | `format` | `migrate` |
| --- | --- | --- | --- | --- | --- | --- |
| `layout` | 支持 | 外部回放（转码，可选 `convert`）、`mcfr`（计算）、`fight`（计算） | 支持 | — | 支持 | 支持 |
| `fight` | 支持 | `layout`（投影）、外部回放（转码，可选 `convert`）、`mcfr` 与 `fight`（计算） | 支持 | — | 支持 | — |
| `match` | 支持 | 外部回放（转码，可选 `convert`）、`layout`（投影）、`fight` 与 `mcfr`（计算） | — | — | 支持 | 支持 |
| `state` | — | — | — | — | — | — |
| `action` | — | — | — | — | — | — |
| `mcfr` | 支持 | `fight` 与 `layout`（投影）、外部回放（转码，可选 `convert`） | 支持 | 支持 | — | — |
| 外部回放（可选 `convert`） | — | `match`（转码）、`layout`（投影）、`mcfr` 与 `fight`（计算） | — | — | — | — |

`state` 与 `action` 在 `match` 内部随对局一起校验。独立 `state` 文档同时支持 `solve` 以及无状态 `rpc` 操作。

## 操作约定

每项操作由名称、参数对象与结果对象定义。顶层动词直接以动词名标识（如 `verify`、`convert`），命名空间下的动词以 `<namespace>.<verb>` 标识（如 `arena.new`）。

命令的位置操作数与选项即命令行形式的参数对象。下文各操作按顺序列出其操作数；`--<field> <value>` 为对应字段赋值，单独出现 `--<field>` 将布尔字段设为 `true`。

[`rpc`](#rpc)、[`solve`](#solve) 与 [`arena`](#arena) 暴露独立的双向 JSON-RPC 2.0 协议，完整定义见 [rpc.md](rpc.md) 与 [solve.md](solve.md)。

## 结果输出

正常结果以单个 JSON 对象输出到标准输出，并携带对应的 `schema` 字段。`schema` 只标明结果种类而不附加版本号：字段形态随当前发行版演进，不并存维护旧版格式。

```json
{"schema": "mechcore.verify-result", "valid": true, "kind": "layout", ...}
```

`verify` 按输入顺序为每个文件输出一行独立 JSON 对象。对于报告类输出，`convert`、`diff`、`query` 与 `solve` 支持 `--format` 选项，默认为 `json`；可指定 `yaml` 输出 YAML 形态，或在操作提供人类可读摘要时指定 `text`。

标准输出仅用于写出结构化结果，不混杂其他信息。进度、告警与诊断信息全部写往标准错误，便于调用方通过管道稳定消费结果的同时让人观察运行状态。

## 错误分类

操作失败时，向标准错误写出单个 JSON 错误对象并返回对应退出码：

```json
{"schema": "mechcore.error", "kind": "refused", "operation": "solve",
 "reason": "this match has no round 99"}
```

| 退出码 | `kind` | 含义 | 责任方 |
| --- | --- | --- | --- |
| `0` | — | 操作完成且结果为肯定 | — |
| `1` | — | 操作完成且结果为否定：文件未通过校验，或两份文件存在差异 | 调用方输入 |
| `2` | `usage` | 命令不符合本契约定义的语法或参数约束 | 调用方命令行 |
| `3` | `refused` | 规则不允许当前请求：非法决策、无法编译的布局、动词不支持的文档类型、或超出模拟器支持边界的战斗 | 调用方请求 |
| `5` | `failed` | 操作无法执行：输入不可读、输出不可写或文件损坏 | 运行环境 |

当模拟器拒绝一场战斗时，错误对象会附加 `sites` 数组，按拒绝原因产生的顺序列出模拟器源码中触发各拒绝的 `file:line` 位置。同一二进制因同一原因拒绝的不同战斗共享相同的 `sites`，便于批量运行按触发点聚合统计；`sites` 不代表调用方可修改的参数，并随源码变动而变化。

退出码 `1` 表示否定答复而非错误，向标准输出写出结果对象而非错误对象。三种错误类别（`usage` = `2`、`refused` = `3`、`failed` = `5`）相互区分，使调用方能够明确分辨命令行用法错误（`2`）、规则拒绝而不应重复提交的请求（`3`）以及环境或输入输出失败（`5`）。

被拒绝的操作绝不产生半套用副作用：被拒绝的决策保持原对局不变，被拒绝的命令不写出任何目标文件。

## `verify`

`verify <file>...` 使用模拟器按各文档类型的契约逐一校验文件。路径可通过位置参数传入；省略位置参数时从标准输入逐行读取，并按输入顺序输出逐文件报告。校验不通过属于否定答复而非错误：所有报告照常写出，进程以退出码 `1` 结束。不可读、未声明 `kind` 或属于 `verify` 不支持类型的文件同样按单条报告输出，其 `kind` 为 `unreadable`，不中断批量校验中的其余文件。

- **布局（`layout`）**：针对当前活跃目录执行编译校验，报告中列出各类已放置实体的计数。
- **对局（`match`）**：先按对局种子校验开局与每回合下一开局态的规则预测，再对每一回合将其决策部署结果经 `convert --to layout` 投影并执行战斗模拟：把模拟战果写回部署终态，并在战斗决定的叶字段（反应堆核心、各编队 `exp`、留存装置与存续场地对象）上与下一回合开局态比对。每一回合均从对局自身记录的开局态起步，因此某一回合被拒绝或存在差异不会阻断后续回合的检验。`fights.rounds` 记录每回合的 `result`：`equal`（一致）；`differs`（存在差异，并列出各差异叶字段）；`unsupported`（附带模拟器拒绝原因）；或 `not_projected`（附带部署态无法投影的原因）。仅当战斗外全部叶字段预测一致、每回合均可合法投影并编译且每场战斗结果一致时，对局才通过校验——唯独显式标记为 `warning` 的回合除外：遇到[顺序敏感初始化的投影告警边界](../document/match.md#2-顺序敏感初始化的投影告警边界)时，仅跳过该告警回合的战斗比对，其余校验照常进行，单独告警不导致对局失败。`error` 字段标明首个失败的检查项。
- **录制（`mcfr`）**：模拟录制内嵌的起始布局并与原录制比对。`comparison` 报告给出双方的时间线摘要。若在某帧出现分歧，模拟在 `first_divergence` 处停止且 `identities_equal` 为 `null`；否则要求完整内容哈希（含结算）与身份清单全部一致。
- **战斗文档（`fight`）**：按与 [`convert --to fight`](#convert) 相同的路径，以文档声明的 `seed` 经模拟器与统一读取器重演其投影布局。当模拟器产出的结果满足[战斗文档根级字段](../document/fight.md#根级字段)的校验规则时通过：包括 `outcome`、若声明了 `asserts` 则逐条对模拟器录制执行 SQL 查询并比对结果行、以及若声明了 `ticks` 与 `hash` 则比对帧数与内容哈希。`compared` 列出实际参与比对的项目，`differences` 按 `diff` 的路径拼写逐项给出文档期望值（`expected`）与模拟器实际值（`actual`）。战斗文档本身不保存逐帧轨迹，因此仅 `hash` 不一致时无法定位分歧帧号，需对完整录制运行 `verify` 或 `diff`。若模拟器拒绝该战斗或读取器无法提取结果，则校验失败并给出拒绝原因。

`verify` 始终只读，绝不修改输入文件。回归钉住结果只来源于真机录制。

`verify --worker` 启动常驻离线校验工作进程，通过标准输入/输出的 JSON Lines 流交互。启动后先输出一条包含 `protocol`（`1`）与 `build` 的问候消息，随后对每条请求返回一条响应直至 EOF。每条请求以 `input` 指向带种子的战斗文档或布局文档：`op: simulate` 接受尚未存在的 `output` 路径，写出模拟器 MCFR 录制并在成功时返回 `valid: true`；`op: compare` 接受 `game` 与 `simulator` 两个 MCFR 路径，对 `fight` 返回下文定义的候选文档字段，对 `layout` 校核双方的投影、上下文、生产者、身份清单与哈希并返回 `kind: layout`（不带 `candidate`）。被拒绝的请求返回含 `error` 字符串的对象且流继续服务。若结果比对因生产者差异失败，会在 `divergence` 中指出分歧 `field` 及可选 `first_tick`。

`verify --candidate <fight>` 针对当前二进制构建校核单个 `source: game` 模板文档。其 `template` 对象返回 `game_build`、`mcfr_format`、`hash_profile` 以及 `sql_blake3`（按顺序将各条 SQL 字符串序列化为紧凑 JSON 数组后的小写十六进制 BLAKE3 摘要）。该检查不启动游戏也不执行模拟。

同时传入 `--game-recording <game.mcfr> --simulator-recording <sim.mcfr>` 时，命令读取该对录制并返回 `candidate` YAML 字符串；两种模式均不写入任何文件。两份录制必须分别具备对应的生产者标识，且与模板的布局、构建号、种子及回合一致（省略地图时解析为默认地图）；双方在时间线、身份清单、内容哈希、轨迹、战果与全部断言查询结果上必须完全一致。若查询失败，或在模板未显式期望空结果的情况下返回空行集，校验不通过且不产出 `candidate`。

候选文档的 `outcome`、`ticks`、`hash` 与断言结果行全部取自真机录制；顶部注释块、紧凑/展开形式与断言 SQL 顺序沿用模板。`differences` 列出相对模板需要人工审阅的变更，包括变更的断言行以及同一哈希剖面下的哈希变动（不同哈希剖面之间的哈希不可直接比较，不列入该列表）。通过校验的候选文档仍可能存在需要审阅的差异。

## `convert`

`convert <in> --to <kind> [<out>]` 从输入派生另一种类型的文档。传入 `--force` 允许覆盖已存在的 `<out>`；转换为 `match`、`layout` 或 `fight` 时传入 `--expanded` 可写出展开态 YAML（对 `fight` 会同时展开确定性输入的 `sub_effects` 与完整实体级 `outcome`）。向 `mcfr` 或外部回放转换传入 `--expanded` 属于 `usage` 错误。未传入 `--force` 时拒绝覆盖已有目标文件，防止静默覆写导致文档溯源丢失；输入文件始终只读。转换对未列入[文档类型与动词](#文档类型与动词)支持表时直接拒绝，并同时指明源类型与目标类型。

当模拟器计算 `fight` 或 `mcfr` 时，`--parallel <n>` 可设定该场战斗计算工作线程数的正整数上限（默认 `1`，并受进程可用并发度封顶）。小规模单位组仍串行执行，录制线程独立运行。调整并发上限不改变战斗过程与内容哈希。向投影或转码操作传入 `--parallel` 属于 `usage` 错误。

**外部回放转 `match`（转码，可选 `convert` 特性）。** 读取外部二进制回放并将记录的对局文档写入 `<out>`，返回写出路径及各回合状态转移的规则预测覆盖情况。无法解析的回放整份拒绝而非部分转换，并在拒绝原因中指明触发拒绝的回放属性。

**`match` 转外部回放（转码，可选 `convert` 特性）。** 将对局导出为 `<out>` 处的外部回放文件；该回放可无损转回逐字节一致的同一对局文档（导出边界与拒绝条件见 [match.md](../document/match.md#2-对局导出为外部回放)）。无法编码的对局直接拒绝并说明原因。结果返回回放路径、地图、种子与回合信息。两类整局转码均拒绝 `--round`。缺少开局或完整前缀的截断对局不能编码为整局回放；若需导出其中某一可用回合，应先将其投影为布局再编码为单回合合成回放。

**`layout`、`fight` 或 `mcfr` 转外部回放（转码，可选 `convert` 特性）。** 将布局导出为 `<out>` 处的单回合合成回放。输入为 `fight` 或 `mcfr` 时，先投影其内嵌起始布局；生成的回放仅携带该起始阵型，不携带原始决策、时间线或结算结果。仅 `layout` 输入接受 `--seed`（用于覆盖布局自身种子），且布局与 `--seed` 二者至少其一必须提供种子。布局须通过编译并满足[外部回放导入导出要求](../document/layout.md#外部回放导入导出)（多场景物理地图、缺失纯经济赠兵专家或超默认装备槽的纯布局无上下文时 fail-closed 拒绝）。结果返回回放路径、物理地图 `map`、原生场景 `map_id`、种子与回合号。

**`match` 转 `layout`（单回合投影）。** `--round <n>` 显式选择已记录回合；省略时选取流中最后一个状态（包括截断对局的最后一个已捕获状态）。不含部署状态的对局被拒绝。输出布局为该回合开战前的阵型，即对该回合开局态应用当回合决策后的投影结果；它只包含对局明确声明的事实，若当回合决策无法被规则结算则拒绝。省略 `<out>` 时向标准输出写出布局文档；提供 `<out>` 时写入目标路径并返回路径与回合号。

触及[顺序敏感初始化的投影告警边界](../document/match.md#2-顺序敏感初始化的投影告警边界)时，转换会向标准错误输出告警并继续产出投影布局。布局无法保留科技研发与移动之间的先后顺序；外部回放转换与对局格式化按 [action.md](../document/action.md#3-标准-12-阶段规范化convert-与-format) 保留必要的动作顺序。`arena` 在结算回合时使用同一条投影路径。

**`match` 转 `fight` 或 `mcfr`（计算）。** 按与 `match` 转 `layout` 相同的规则选取并投影目标回合的状态与决策，再在模拟器中重新执行该场战斗，而非从后续对局状态反推战果。随机种子由对局提供，因此拒绝 `--seed`。截断对局仅使用其已包含的决策。

**`fight` 转 `layout`（投影）。** 经与复现战斗时相同的投影路径提取战斗文档的起始布局（保留种子、回合与初始经验），丢弃结算战果、断言、`source`、`ticks` 与 `hash`，不运行模拟。省略 `<out>` 时写往标准输出；提供 `<out>` 时落盘并返回路径与回合号。

**`layout` 转 `mcfr`（计算）。** 从布局出发运行单场战斗模拟，可用 `--seed <i32>` 覆盖布局自带种子。返回模拟结果，包含终局结构、各类哈希以及性能剖析数据；提供 `<out>` 时同步写出符合 [mcfr.md](../mcfr/mcfr.md) 的录制文件。

性能剖析数据用于跨改动追踪模拟器耗时，包含总耗时、相对战斗游戏时间的倍率，以及可加总至总耗时的五个阶段耗时：`prepare`（构建场景）、`step`（逐帧推进规则）、`snapshot`（读出每帧状态）、`record`（对每帧计算哈希并在留存录制时写入）和 `finish`（关闭录制并在落盘时回读各帧哈希校核结果哈希）。此外还报告战斗规模指标 `unit_ticks`（每帧存活机甲数累计之和）、`peak_live_units`（峰值存活机甲数）、单帧与单 `unit_tick` 的 `step` 耗时，以及 `step` 耗时最长的帧号与其当时机甲数。需要函数级火焰图采样时，可使用 `cargo build --profile profiling -p mechcore` 构建保留符号表的优化版本，并配合外部采样器（如 `samply` 或 `cargo flamegraph`）。

**`fight` 转 `mcfr` 或 `fight`（计算）。** 以战斗文档自身声明的种子模拟其投影起始布局，因此不接受 `--seed`。转换为 `fight` 时产出重新模拟的 `source: simulator` 战斗文档（并对旧构建起始布局经由当前 `ModPack` 的 `compat/aliases.yaml` 执行透明静态迁移）。

**外部回放转 `layout`（投影，可选 `convert` 特性）。** 选取对局快照与双方玩家共有的正整数回合；`--round <n>` 显式指定回合号，省略时选取可用的最大回合号（而非条目计数）。标准整局回放沿用「外部回放 → `match` → `layout`」路径；单回合合成[布局回放](../document/layout.md#外部回放导入导出)直接恢复其快照与指令，前置空占位回合不计为可用回合。所选回合不存在或不可表达时直接拒绝，不回退至其他回合。

**外部回放转 `mcfr` 或 `fight`（计算，可选 `convert` 特性）。** 沿用上述回合选取规则，将外部回放投影得到的布局交由模拟器执行；不支持的投影直接拒绝。

**`mcfr` 转 `layout`（投影）。** 从通过校验的 MCFR 档案中读取 `layout.json` 并输出标准布局文档；即使该录制的战果无法映射为战斗文档，仍可导出其起始布局，并保留原始种子与回合号。输入为 `layout`、`fight` 或 `mcfr` 时拒绝 `--round`；仅外部回放与 `match` 在选取单回合导出 `layout`、`fight` 或 `mcfr` 时接受 `--round`。除 `layout` 外的输入均拒绝 `--seed`。

**`mcfr` 转 `fight`（投影）。** 从录制档案读取战斗结算结果，与内嵌起始布局组合写出[战斗文档](../document/fight.md)：`source` 依据录制的 `producer` 设为 `game`（真机录制）或 `simulator`（模拟器写出），`ticks` 与 `hash` 直接取自录制。全部结果均从录制读取而非重新计算；若录制缺少任一必需结果则拒绝并列出全部缺失项，不写出文件。省略 `<out>` 时写往标准输出；提供 `<out>` 时写入目标路径并返回路径、回合号与 `source`。

[MCFR 战果投影契约](../mcfr/mcfr.md#与战斗结局fightoutcome的边界与投影契约)从结算段读取反应堆核心伤害、编队终局经验与留存装置，并经身份清单将编队关联回部署索引、将终局存续的护盾与油污网格关联回对应的战场技能条目；同一位置重复释放的技能仍保持彼此区分。

**`layout` 转 `fight`（计算）。** 按与 `convert --to mcfr` 相同的方式（含 `--seed`）模拟布局，再按 `mcfr` 转 `fight` 读取所产录制，写出 `source: simulator` 的战斗文档。

## `diff`

`diff <left> <right>` 报告两份同类型文件之间的差异；若存在差异则以退出码 `1` 结束。传入两种不同类型文件时直接拒绝。

比较两份**布局**或两份**战斗文档**时，先将双方规范化，再以 JSON Pointer 形式报告每个差异字段及双方取值。单位、建筑与装置按 `index` 对齐而非按数组下标对齐，因此插入一条记录只报告为一次新增，而不会导致后续所有元素级联报错。

比较两份**录制**时，`equal` 比对包含结算在内的完整内容哈希；`first_divergence` 仅比对逐帧哈希，因此在仅结算存在差异时保持为 `null`。`left` 与 `right` 分别给出两份录制的 `result_hash` 与总帧数。随后对双方共有的每一帧执行**逐字段比对**：每个对象被展平为叶字段，叶字段的字段组为其路径剥离对象标识与列表下标后的结果（例如 `unit 2` 的 `skills[0].enabled.attack_target` 归入 `units.skills.enabled.attack_target`）。仅单侧存在的对象记入 `<collection>.present`，每帧事件列表记入 `events`。`fields` 按点分路径嵌套汇总每个存在差异的字段组及其首次分歧帧、末次分歧帧与差异帧数；`fields_equal` 表示是否全部字段组均无差异。

编队按 `formation_id` 对齐，统计按 `(team_id, recorder, recorder_id)` 对齐，事件按帧内序号（含完整负载与来源阵营）对齐。`layout`、`identities` 与 `settlement` 数组报告帧外差异；规范布局与身份清单不在内容哈希范围内，仅在通过 `--fields layout,identities` 或其子路径显式选中时影响判定结果。`--fields settlement` 选中结算结果，支持如 `settlement.teams.score` 等字段前缀。

`at` 详细展开单个关键帧：默认为所选字段组的首个分歧帧，或由 `--tick <n>` 显式指定。它列出该帧所有差异叶字段的双方取值、双方在当帧与前一帧的事件列表，以及差异涉及的每个对象在双方当帧的状态（如当前血量或阵亡/摧毁帧号）。`--fields <group>,...` 将整份比对限定在指定字段组及其子树内：所选字段组决定进程退出码，而 `equal` 与 `first_divergence` 仍反映完整录制的全局比对（例如当两份录制仅在其他字段存在差异时，指定 `--fields units.motion_state` 会以退出码 `0` 返回）。`--format text` 输出适合人工阅读的文本报告。

录制的内容结构与等价判定由 [mcfr.md](../mcfr/mcfr.md) 定义。

## `query`

`query <file>... --sql <sql>` 在内置 SQLite 引擎中对单份或多份录制档案的表执行 SQL 查询，无需借助外部程序即可分析录制数据。`--sql-file <path>` 从文件读取 SQL，`--query <name>` 执行二进制内置的命名查询，`--schema` 导出可查询的表清单、主键与列定义，以及全部内置命名查询的说明与参数。以上四个选项必须且只能指定其一。

SQL 可包含一条或多条由分号 `;`（位于字符串与注释之外）分隔的语句，按序执行并以最后一条语句的结果作为输出。前序语句可创建临时表、视图或索引供后续语句使用，每条语句引用的录制表在语句准备阶段按需填充。语句中的 `:name` 命名参数通过 `--param name=value` 绑定（每个参数名至多传入一次），可解析为整数或数值时按数值绑定、否则按文本绑定，并作用于所有引用该参数的语句；传入了未被任何语句使用的参数、缺少语句所需参数，或 SQL 中不含有效语句，均属于 `usage` 错误。

**多份录制查询。** 单份录制的表不加库前缀；传入两个路径时自动命名为 `left` 与 `right`（与 `diff` 一致）；亦可用 `name=path` 为任意数量的录制显式命名（名称仅允许小写字母、数字与 `_`，且不得为 `main` 或 `temp`），查询时以库名前缀访问（如 `left.units`、`right.units`）。重复命名属于 `usage` 错误。`meta` 表在文件元数据之外包含每份录制的 `path`，`fight.producer` 标明实际录制生产者。

结果包含 `columns`（输出列名数组）与 `rows`（按结果顺序排列的值数组列表）。`--format text` 以对齐列宽的表格形式输出。

**表与列布局规则。** 录制的每个成员映射为同名表；录制中省略的逐帧成员表现为空表。各成员的列由其 Schema 经统一规则展开：

- 标量字段直接映射为同名列；
- 结构体字段展开为所属行的 `<struct>__<field>` 列（如位置展开为 `position__x`、`position__y`、`position__z`，事件来源展开为 `source__kind`、`source__id`）；双下划线 `__` 专用于分隔表名与列名中的路径层级，格式自身字段名不含 `__`，保证无命名冲突。可空结构体额外增加 `has_<struct>` 列（存在时为 `1`），用于区分结构体整体为空与内部字段为空；
- 列表字段拆分为独立子表 `<table>__<list>`，每个元素占一行，依次包含父行主键、`ordinal`（0 起始元素下标）及元素展开列（标量元素列名为 `value`）。更深层嵌套列表的表将父层 `ordinal` 按父列表名加前缀，例如 `units__skills__enabled__weapons` 的主键为 `tick`、`unit_id`、`skills_ordinal` 与 `ordinal`；
- 枚举列存储 [mcfr.md](../mcfr/mcfr.md#公共类型与枚举标签) 定义的标签名（含 `ObjectRef` 的 `kind`）；`events.reason` 因枚举定义随事件类型变化而在基表中保留整数标签，各事件分类型视图则还原为标签名；
- 定点数、`tick_hash` 及其他整数按原始存储值保留（无符号 64 位整数在 SQLite 有符号整型中保持原始位模式），二进制值以小写十六进制字符串表示。

各逐帧成员表以 `tick` 加上格式规定的行序标识为主键：`unit_id`、`projectile_id`、`building_id`、`shield_id`、`terrain_id`、`formation_id`、`statistics` 的记录者标识，以及 `events` 的 `ordinal`。`meta` 表以 `key`/`value` 形式包含 `meta.json` 的九项字段、原始 `layout.json`、`identities.json` 以及输入 `path`。单行视图 `fight` 暴露 `producer`、`game_build`、`format`、`hash_profile`、`result_hash`、`tick_count`、`terminal_tick` 与 `combat_round`。多录制模式下 `--schema` 在 `database` 字段标明每张表所属录制，标注每张表是否参与内容哈希，并给出每列在成员中的位置及枚举列的合法标签集合。

**事件分类型视图。** 每种事件类型都在 `events` 之上提供 `ev_<kind>` 视图（如 `ev_damage`、`ev_buff_removed`），仅筛选该类事件行并保留 `tick`、`ordinal`、对象引用以及该类型允许设置的负载列；带有 `reason` 的事件视图将其转为该事件专属枚举的标签名。

**按部署位置查询编队。** `layout` 单行表提供 `game_build`、`map`（物理地图 slug）、`seed` 与 `round`。`layout_units` 以 `side` 与稀疏部署索引 `placement` 为主键，经身份清单提供 `team_id`、`name` 与初始 `formation_id`。存活机甲的当前编队在发生阵营转换或战中衍生创建后可为 `null`。

**身份与来源表。** `identities.json` 的七个分段映射为 `identities_buildings`、`identities_formations`、`identities_missiles`、`identities_shields`、`identities_skills`、`identities_terrains` 与 `identities_units`；`identities_buildings__members`、`identities_formations__members` 与 `identities_skills__positions` 保留各自数组内的 `ordinal`。在两帧快照之间诞生并阵亡的机甲仍保留身份记录，可通过父对象或召唤技能 ID 关联溯源。战场技能释放按阵营与布局序号标识，其实际结算子效果见 `ev_battle_skill_resolved`。仅从未进入过存活快照的召唤单位携带 `identities_units.initial_max_life`；仅从未进入过快照的部署或空投护盾携带 `identities_shields.initial_max_energy`。

除 SQLite 内置函数外，查询引擎额外提供：`q32(x)` 将 Q32.32 定点数转为浮点数，`sqrt(x)` 与 `hypot(x, y)` 分别计算平方根与二维向量模长。

查询缓存初始化时仅读取三份 JSON 头，Parquet 表按 SQL 实际引用延迟物化；若需对全部状态与事件执行完整性校核，应显式打开录制执行校验。

**查询缓存。** 录制的解码表缓存在按录制内容与当前二进制共同命名的数据库文件中：同一二进制后续再次查询同一录制（无论文件移动到何处）可直接复用已解码表，不同构建版本的二进制则重新建表。缓存目录由环境变量 `MECHCORE_QUERY_CACHE` 指定，默认为 `/tmp/mechcore-query`（由系统自动清理；无 `/tmp` 的平台使用系统临时目录）。对同一录制的并发查询共享同一缓存文件，每张表只填充一次。`--no-cache` 将本次查询限制在内存中；若缓存目录不可写则自动退回内存模式并在标准错误给出提示。

`query` 同时从 `meta.json` 的结算对象导出 `settlement_teams(team_id, score, core_damage)`、`settlement_contraptions(team_id, deployment_index)` 与 `settlement_formations(formation_id, team_id, experience, max_experience)`，均不含 `tick` 列。编队经验与经验上限保留 Q32.32 编码，可用 `q32()` 读取；`core_damage` 为对手阵营得分。`--schema` 完整列出这些视图。

## `format`

`format <document>` 将文档按规范形式写出，传入 `--write` 时原地覆写。支持 `layout`、`fight` 与 `match` 三种类型。文档顶部的连续注释块及其中的空行原样保留，文档内部的注释不予保留；无顶部注释块时的前导空行会被移除。对于声明了与当前加载 `ModPack` 的 `compat_build`（缺省为 `pack_version`）不一致的旧构建号（`build` / `game_build`）的文档，`format` 仅做语法级规范拼写（以及战斗断言的 SQL 格式化），不改动 `build`、实体名或动作序列，且拒绝 `--expanded`（旧版本文档请使用 [`migrate`](#migrate) 迁移）。对当前版本对局文档，`--expanded` 将双方 `tech_loadout` 展开为单位到科技列表的完整映射（即使原值为 `"full"`），并将每回合的 `reinforce_pool`（开启增援时含第 0 回合）展开为完整活跃普通增援池卡牌列表（而非 `{removed, added}` 差值）；对当前版本布局或战斗文档，`--expanded` 为双方随机圆散布类 `tactics`（`orbital_bombardment`、`lightning_storm`）展开 `sub_effects`（存续型 `sticky_oil_bomb` 与静态几何技能保持紧凑，其几何、落地时间表与油污模板位于静态目录）；此外，`convert --to fight --expanded` 会同时输出完整的展开战果（[fight.md](../document/fight.md#展开战果expanded)），而 `format --expanded` 对战斗文档会规范化并保留已有的展开战果，不会为紧凑战果重新模拟。不传 `--expanded` 时，展开态输入（含 `sub_effects` 与展开战果）经校验后统一收口回紧凑规范形式。

战斗断言中的 SQL 使用 `syntaqlite` 内置的 SQLite 方言与默认样式格式化：80 列行宽、2 空格缩进、关键字大写并以分号结尾，同时正确处理 SQL 字符串与注释。存在语法解析错误的断言会在写出文件前被拒绝。普通读取与规范序列化原样保留 SQL 文本，SQL 重写仅发生于 `format`。

对局格式化按 [action.md](../document/action.md#3-标准-12-阶段规范化convert-与-format) 从每回合的开局态与部署终态重建标准动作序列。历史动作序列仍保持可读；格式化仅在重建序列验证能复现原部署终态后才改写动作段，从不改写已记录的状态段，也不运行战斗模拟。

## `migrate`

```sh
mechcore migrate <document.yaml> [--round <n>] [--write] [--expanded] [--report <path>]
```

使用当前加载 `ModPack` 的 `compat/aliases.yaml` 与规则内标记 `retired: true` 的退役增援卡表对旧构建版本的 `layout` 或 `match` 文档执行纯静态迁移至当前规则包版本（`compat_build` / `pack.version`），向标准输出写出规范 YAML（传入 `--write` 时原子原地覆写），并可通过 `--report <path>` 写出结构化 JSON 报告 `mechcore.migrate-report`。`migrate` 从不执行战斗模拟，且拒绝 `kind: fight`（如需在当前模拟器下重算 `source: simulator` 战果，使用 `convert <fight.yaml> --to fight`；如需更新 `source: game` 夹具，须在目标版本参考执行器上重新录制）。对 `layout` 执行别名映射、刷新单位 `exp` 并校验编译；对 `match` 提取单个可玩回合（`--round <n>`，默认取最后一个非终局回合）为截断 `kind: match`，携带该回合 `state` 与校验后的 `action`，保留原始 `source`，并在新版本涨价导致补给缺口时补齐回合开局 `supply`。完整规范见 [migrate.md](migrate.md)。

## `rpc`

```sh
mechcore rpc [--parallel <N>]
```

在标准输入输出上启动常驻无状态 JSON-RPC 2.0 服务（`stdin`/`stdout` 使用 JSON Lines，诊断信息写往 `stderr`），基于显式不可变上下文（`state` JSON 对象、`ref` 或 `layout` JSON 对象）暴露 `initialize`、`rules`、`assets`、`convert`（纯内存 YAML/JSON 文档转规范 JSON 对象）、`act`、`simulate`（含有限战斗观测与 `until: {"tick": 0}` 停帧观测）、`timeline` 以及 `$/cancel`。完整线路协议、上下文解析、`until`/`collect` 谓词及错误分类见 [rpc.md](rpc.md)。

## `solve`

```sh
mechcore solve <match.yaml|state.yaml> --side blue|red --bot '<command>' \
  [--round <n>] [--timeout <seconds>] [--parallel <n>] [--log <file.jsonl>]
```

只读加载 `match` 或独立回合开局 `state` 文档，启动单个常驻 Bot 子进程，完成 `initialize` 握手并下发一条展开态纯 JSON `solve` 请求，同时在同一对管道上提供反向无状态 RPC 服务（[rpc.md](rpc.md)），校验 Bot 返回的决策序列并将结果输出至标准输出。完整契约、展开态 `problem` 结构、进程生命周期与 `--log` 格式见 [solve.md](solve.md)。

## `pack`

```sh
mechcore pack profile set <name> --base <pack> [--overlay <ov>]... [--force] [--format json|yaml|text]
mechcore pack profile list [--format json|yaml|text]
mechcore pack profile show [<name|file>] [--format json|yaml|text]
mechcore pack profile use (<name> | --clear) [--format json|yaml|text]
mechcore pack profile remove <name> [--format json|yaml|text]
mechcore pack list [--available] [--source <name>] [--refresh] [--format json|yaml|text]
mechcore pack inspect <path|id[@ver]> [--overlay] [--format json|yaml|text]
mechcore pack bundle <dir> (-o | --output) <out.mpack> [--force] [--format json|yaml|text]
mechcore pack add <dir|.mpack|url|id[@ver]> [--source <name>] [--sha256 <hex>] [--force] [--format json|yaml|text]
mechcore pack remove <id[@ver]> [--overlay] [--format json|yaml|text]
mechcore pack source add <name> <url> [--no-fetch] [--format json|yaml|text]
mechcore pack source list [--format json|yaml|text]
mechcore pack source update [<name>] [--format json|yaml|text]
mechcore pack source remove <name> [--format json|yaml|text]
```

管理本地 [ModPack](../modpack/pack.md#本地包库pack-store与静态源索引) 包库、声明式 Profile 组合、打包 `.mpack` 归档与维护静态源索引，无需传入全局 `--profile`。

- **`pack profile {set,list,show,use,remove}`**：管理 `<pack_home>/profiles/<name>.json` 与默认激活标记 `<pack_home>/active-profile`。`set` 在落盘前完整解析并编译基础包与全部叠层（fail-closed），显式文件系统路径规范化为绝对路径以确保任意工作目录可用，逻辑 `<id>[@<version>]` 引用原样保留；`show` 解析并打印合成后的 `pack_info`（含 `schema_version`、`compat_build`、`fingerprint`、`behavior_machines`、`has_assets`）与实际路径；`use <name>` / `use --clear` 设定或清除默认激活配置；`remove` 删除命名配置（若当前激活该配置则同步清除激活标记）。

- **`pack list`**：默认纯离线列出本地 Pack Store 中已安装的完整包与叠层包；传入 `--available` 时查询已登记源的本地缓存索引（仅显式传入 `--refresh` 时联网刷新缓存，可用 `--source <name>` 限定单一源）。
- **`pack inspect`**：读取本地目录、`.mpack` 归档或本地 Pack Store 引用，执行完整清单校验、规则编译（完整包）与可选资产清单校验，输出 `id`、`version`、`kind`、`compat_build`、`extends`、`capabilities`、`fingerprint`、`has_assets` 与文件计数。
- **`pack bundle`**：在完整校验后将源目录确定性打包为 `-o <out.mpack>`（未传 `--force` 时拒绝覆盖已有文件），并输出 `fingerprint`、`sha256`、`size_bytes` 与 `file_count`。
- **`pack add`**：支持本地目录、本地 `.mpack`、直链 URL（`https://` 或测试用 `file://`）或已配置源中的 `<id>[@<version>]`；下载与安装时强制校验可选/索引声明的 `sha256` 与规则 `fingerprint`，多源同名且未传 `--source` 时拒绝，已存在同 `<id>@<version>` 且未传 `--force` 时拒绝；通过校验后原子写入 Pack Store。远程 `https://` 拉取需启用可选 `pack-manager` Cargo 特性。
- **`pack remove`**：从本地 Pack Store 移除指定包或叠层（省略 `@<version>` 且存在多个版本时拒绝，要求显式指定版本）。
- **`pack source {add,list,update,remove}`**：维护 `<pack_home>/sources.json` 与 `<pack_home>/cache/sources/<name>.json`；默认不内置任何远程源。

## `arena`

```sh
mechcore arena new --blue 'python3 blue.py' --red 'python3 red.py' \
  --seed 7 --no-reinforce --full-tech --timeout 0 >match.yaml
mechcore arena load match.yaml --round 3 --blue 'python3 blue.py' --red 'python3 red.py' \
  --timeout 0 --log continuation.jsonl >continuation.yaml
```

在内存中通过共享双向 JSON-RPC 2.0 协议（[rpc.md](rpc.md)）向两个常驻 Bot 子进程连续派发回合开局 `solve` 问题（[solve.md](solve.md)）以推进整场 1v1 对局，并在终局后向标准输出写出最终规范对局文档。完整命令行选项、调度顺序、部署回合超时与非法动作判负（`concede`）裁决以及日志格式见 [arena.md](arena.md)。

## 待决问题

无。
