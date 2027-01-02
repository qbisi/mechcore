# 模式的 Starlark 接口

## 范围

本文定义模式脚本与宿主之间的加载、数据交换、声明和失败行为。生命周期见[模式契约](mode.md)，动作的文档表示见[动作契约](../document/action.md)。脚本示例中的业务名称只对声明它们的模式有效。

## 模块与沙盒

`modes/<mode>/mode.star` 是唯一入口。只允许加载同一模式目录内的 `<slug>.star` 模块。`mode.md` 仅供阅读，不能导入，不进入源码表。

`mechcore-mode` 独占 Starlark 依赖，只从合并后的源码表加载模块。缺失引用、循环、超过 32 层的依赖链、入口不可达的模块及求值错误均导致模式编译失败。模块求值后冻结并跨对局共享。每次求值使用独立环境，设置一百万 tick 和 16 MiB Starlark 堆预算，这两项不等同于进程资源上限。

## 初始化与目录

宿主在独立草稿上调用一次 `initialize(mode)`。入口返回 `None`。脚本从只读目录查询规则、实例化后的 Perk 身份、可选模板名、作用域及独立的装备身份。两类定义均提供可选价格、过滤条件、战斗效果和 `mode_data`。价格缺省不能折算为零。私有数据中的引用由脚本按目标类别校验，不在宿主硬编码授予类型。脚本检查私有数据、建立索引并注册动作。模式编译结束时解析前向引用，拒绝缺失引用、重复注册或非法字段声明。失败丢弃草稿，运行期间不重复初始化。

### 静态数据注册与查询

`mode.rules` 是只读映射。`perks[scope][name]` 提供展开后的字段及由声明位置推导的 `owner`，独立声明的 `owner` 为 `None`。`equipments[name]` 独立查找。`units`、`structures`、`tactics` 和 `maps` 按名称查找。实体的 Perk 集中按作用域提供。缺省价格用键缺失表示。可选的 `card_id`、`variant_groups` 和 `mode_pins` 提供兼容表固定的编号与分组顺序，不决定获取资格。

- `mode.register(name, data)` 在初始化期间以唯一的 slug 注册静态数据快照，成功返回 `None`。接受字符串键映射、列表、元组、布尔、有限数值、字符串和 `None`，元组按列表保存。修改传入对象不会修改已注册的快照。名称重复、非法值或超限导致初始化失败，所有注册一起撤销。
- `query(catalog, request)` 是可选的模式只读查询入口。`catalog` 保存已冻结的注册项，`request` 是调用方提供的只读数据。输入结构和结果由模式定义。查询不能重新注册、写入目录或使用对局随机流。缺失入口、脚本错误和非法结果均返回错误。
- 数据交换限制嵌套深度为 64 层，每次初始化或每次查询输出的展开数据预算为 16 MiB。共享子对象按出现次数计费。这一预算独立于解释器堆限制。

## 模式状态读写

Rust 解析文档外层和通用字段，将根级、蓝方和红方的 `mode_state` 分别映射为 `shared`、`blue`、`red`，一次交给模式处理。YAML 与 JSON 共用以下 Starlark 接口。脚本处理普通数据值，无须解析文档文本。

| 接口 | 职责 |
| --- | --- |
| `decode_state(ctx, raw)` | 读取显式输入，处理继承、可推导的默认值和紧凑表示，返回完整的模式数据 |
| `validate_state(ctx, state)` | 校验完整模式数据、跨席位约束及与通用棋盘的一致性，失败时报告字段路径和原因 |
| `encode_state(ctx, state)` | 根据文档上下文和 `ctx.expanded` 输出三个位置的模式数据，保持内存状态不变 |

`ctx.kind` 区分 `match_header`、`match_round` 和 `standalone`。上下文按场景提供回合、根种子、物理地图 slug `ctx.map` 和只读规则。读取 Match 头时先校验静态配置。处理回合段时，Starlark 从只读的 `ctx.header` 显式选取继承字段，Rust 不自动深合并。例如 Standard 从头部继承 `reinforce.enabled`，从回合段读取同一映射下的 `pool` 和 `offers`。段内重复声明头部专属字段即拒绝。独立 State 不依赖 `ctx.header`。

动作、求解、比较和哈希均使用完整逻辑状态。紧凑输出只省略在相同上下文下可精确恢复的值。恢复部署快照不得重置已消耗的额度。读写和校验不执行动作、不发放资源、不重新抽牌、不推进随机流。在同一文档上下文下，紧凑与展开两种输出均须满足 `decode_state(ctx, encode_state(ctx, state)) == state`。

Rust 提供类型、范围、字段路径及未消费字段检查等通用辅助能力。模式定义私有字段和语义约束，逐层拒绝未知字段，错误路径使用原文档位置，如 `blue.mode_state.shop.buys_remaining`。解码时检查原始字段，禁止先丢弃未知字段再校验。

### 上下文与回合开启

`ctx.board` 是剥离三处 `mode_state` 后的只读棋盘。`ctx.rules` 和 `ctx.catalog` 分别提供展开规则和模式已注册的数据。`ctx.round` 在头部为 `None`，回合段与独立断点使用整数。`ctx.header` 只在段内提供已解析的三个模式数据映射。`ctx.fields(mapping, allowed, path)` 拒绝不在允许集合中的键，`ctx.integer(value, path, low, high)` 校验闭区间内的有符号 32 位整数并返回原值。两者出错时保留传入的字段路径。

`ctx.seeded(seed)` 返回从正整数种子初始化的四个无符号 64 位字。`ctx.seeded_indices(seed, bounds)` 从种子建立独立临时流，依次按正上界抽取从零开始的下标，返回下标列表和临时流末态。两者均不读取或修改持久断点。

新建对局时，`create_match(ctx, options)` 根据 `ctx.seed`、可选的 `ctx.map` 与模式选项返回头部字段。宿主补入 `kind`、`mode`、`seed` 与有效构建并解码。指定地图时，返回的物理地图必须相同。`initial_state(ctx, header)` 接收已解析的模式头部数据和 `ctx.options.random_map`，返回第零回合段。读档只解码已有断点，不重复创建或发放。

`decision_policy(ctx, state)` 在 `ctx.options` 为空时返回布尔值，表示断点能否作为回合开局请求决策。裁决请求携带 `slot` 和 `failure`，模式可返回供该席位提交的动作序列，返回 `None` 则无法裁决。替代动作须通过完整提交校验。

`open_round(ctx, state)` 接收上一轮已结算的模式数据。`ctx.board` 保留已结算棋盘，回合号前进一轮。`ctx.options` 传递模式约定的开局输入。脚本返回 `{state, blue, red}`，其中 `state` 是三个位置的完整模式数据，`blue` 和 `red` 是各自的棋盘字段变更。允许更新 `supply`、`perks`、`units`、`next_index` 和 `tactics`，分配器不能回退。双方与新断点一起通过校验后才发布。错误或资源超限丢弃本次调用的全部变更。

开启回合或执行动作时，`ctx.draw(words, bound)` 从四字非全零断点取一个 `[0, bound)` 下标，返回下标和新断点。`ctx.land(slot, bounds, occupied, width, depth)` 按所选席位的朝向在本方局部坐标中寻找默认落位，区域用左下角和宽深表示，占用矩形用中心和宽深表示。按世界坐标网格搜索，返回局部中心坐标，无法落位时报错。读写和校验入口不提供这两个操作。

## 动作注册

`mode.action(name, fields = ..., apply = ..., normalize = ...)` 在初始化上下文中注册动作。`name` 是模式内唯一的动作名，`type` 由宿主保留。`apply` 接收该步事务上下文和已解码的操作数。声明可供只读反射，反射结果不包含可执行函数。未声明 `normalize` 的动作中断移动连续段。

### 动作字段声明

模式注册动作时提供字段映射。字段默认必填，只有 `optional(T)` 可省略。带静态默认值的 `optional(T, default = ...)` 在读取时补值，规范输出省略等于默认值的字段。无默认值时保留缺省语义。注册时校验声明与默认值并冻结，YAML、JSON、RPC、规范输出及语法反射共用同一份声明。

| 类型 | 约束 |
| --- | --- |
| `string`、`integer()`、`boolean` | 严格区分字符串、有符号整数和布尔值。整数可声明下界 |
| `record(fields)` | 固定键映射，逐层拒绝未知字段 |
| `list_of(T)` | 保序的同类型列表 |
| `one_of(fields)` | 映射恰好包含一个已声明的键，按该键对应的类型读取值 |

初始化参数 `mode.types` 提供上述声明构造器、`index`、`position` 和 `consecutive_move`。Standard 自行定义 `skill_target`。下例展示类型及注册时使用的字段映射。

```python
t = mode.types
index, position = t.index, t.position
string, boolean = t.string, t.boolean
one_of, list_of, optional = t.one_of, t.list_of, t.optional

# Standard
skill_target = one_of({
    "unit": index,
    "construction": index,
    "area": list_of(position),
})
release_fields = {"index": index, "name": string, "target": skill_target}
move_fields = {"index": index, "position": position, "rotated": optional(boolean, default = False)}
purchase_fields = {
    "name": string,
    "scope": optional(string, default = "global"),
}
```

Rust 按声明检查缺失、未知字段、类型和范围，错误定位到席位、动作下标及嵌套字段路径。Starlark 处理身份解析、跨字段约束和状态相关的合法性，必要时调用引擎原语检查空间与目标。例中 `scope` 缺省为 `global`，不接受 `unit` 或 `structure` 定位参数。`target.area` 的点数由具体技能规则约束。注册声明不引入业务身份类型或跨字段条件表达式。

### 连续同区移动声明

动作注册只开放 `consecutive_move` 一种序列消冗策略。Standard 的声明如下，`move_fields` 沿用上节定义。

```python
mode.action(
    "move_unit",
    fields = move_fields,
    apply = move_unit,
    normalize = t.consecutive_move(),
)
```

`consecutive_move()` 默认读取 `index` 和 `position`。可用 `consecutive_move(unit = "formation", position = "destination")` 指向其他字段名。注册时检查两者分别为必填的编队索引和位置类型。脚本不能直接重写动作序列。

只读入口 `movement_region(ctx, position)` 返回地图上的区域名称。宿主从每步执行前的编队读取起点，与目标位置分别求区域。缺少入口、查找失败或区域不同均中断连续段。完整重放与等价回退见[动作规范化](../document/action.md#2-连续同区移动消冗)。

## 执行上下文与失败

宿主向动作处理函数提供本方可见状态、只读目录和受约束的[底层操作](mode.md#决策与原语)。访问越权、目标无效、空间冲突或脚本拒绝时撤销当前事务。宿主保留席位和原动作下标，字段错误还原为文档路径。脚本异常或资源超限不能当作合法空动作。

`apply(ctx, args)` 只读访问 `ctx.slot`、`ctx.board[ctx.slot]`、`ctx.player`、`ctx.shared`、回合与静态目录。对方棋盘和对方私有状态不可见。`args` 不包含分派字段 `type`。处理函数返回映射，可包含以下键，缺省保留原值。

| 键 | 含义 |
| --- | --- |
| `player` | 本方完整模式数据 |
| `shared` | 本方提议的完整共享模式数据 |
| `board` | 本方需要替换的棋盘字段，可更新余额、持有、编队、建筑、装置、分配器和战术条目 |

宿主逐步校验。已消耗的实例索引不能再次分配。`ctx.area(deployment, points, bounds, enemies)` 按技能部署定义投影并校验区域，`bounds` 为本方坐标下的最小和最大角点四元组，`enemies` 为敌方固定塔的本地坐标列表。它可以在读档时复核已投影点列。

双方从相同断点独立执行。可选入口 `finish_actions(ctx)` 校验已提交序列（包括显式空序列），返回 `None` 表示继续，`{"stop": True}` 表示停止收集。后续未请求席位保持原态，免除其末检。完整提交、投影、结算与历史回放共享同一判定，不能借此忽略已提交的非法动作。仅一方修改共享数据时使用该提案。若两方均修改，必须由 `merge_shared(base, blue, red)` 读取原值及两份提案并返回完整共享数据。合并后再次校验双方和共享状态，失败丢弃全部变更。

规则拒绝可以附稳定的 `code` 和结构化 `details`。宿主保留席位、动作下标和字段路径，模式不能覆盖宿主定位信息。调用者不依赖错误文本作判断。

## 结算与终局

`battle_map(ctx, state)` 返回当前物理地图名或 `None`。模式须允许宿主在尚未提交的开局校验棋盘。完整部署先做序列末校验，返回 `None` 时跳过模拟并直接结算。

`settle_round(ctx, state)` 读取完整模式状态与 `ctx.options` 中按席位组织的战果。无需战斗的决策可以传 `None`。返回值必须恰有一个分支。

- `{"state": ...}` 提供结算后的完整模式数据。可同时返回 `board`，按席位提交结算引起的棋盘变更。宿主验证后原子开启下一回合，对外只发布已完成开局的断点。
- `{"result": ...}` 返回本轮终局。`round` 必须等于当前回合，`winner` 必须是符合 [Match 结果](../document/match.md#2-终局判定与-result-段) 的席位列表，单胜返回 `["red"]` 或 `["blue"]`，平局返回 `[]`，拒绝标量。其余字段由模式解释。终局不再执行开局。

所有上下文均仅在本次调用内有效。序列末校验、状态校验与反射不能推进持久随机流。
