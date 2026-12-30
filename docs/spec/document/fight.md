# 战斗文档规范（Fight）

## 范围

战斗文档（`kind: fight`）在单场战斗所起步的[布局](layout.md)旁独立记录本次战斗的结局（`outcome`），完整包含纯净起始布局（`map`、`sides` 与可选 `structure_levels`）、本次战斗使用的随机种子 `seed`、根级按队伍组织的 `outcome` 结局段（`blue` / `red`）、可选的录制 SQL 断言（`asserts`）以及可选的轨迹哈希钉住（`ticks` 与 `hash`）。任何模拟后端以该 `seed` 执行其起始布局，都必须得出与文档一致的 `outcome`。

```yaml
kind: fight
source: game
map: training_base
seed: 4242
round: 3
sides:
  north:
    team: red
    units:
    - {name: arclight, index: 0, position: {x: 0, y: -100}}
    tactics:
    - {name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 60, y: 150}]}
  south:
    team: blue
    modifiers: [extended_range_marksman]
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -50}, exp: 12/650}
    contraptions:
    - {name: interceptor, index: 0, position: {x: 5, y: -95}}
    tactics:
    - {name: shield_airdrop, standing: {position: {x: -150, y: -150}}}
outcome:
  blue:
    core_damage: 0
    units:
    - {index: 0, exp: 170}
    shields:
    - {source: battle_skill, ordinal: 0, retained: false}
    interceptors:
    - {index: 0, retained: false}
  red:
    core_damage: 37
    units:
    - {index: 0, exp: 40}
    oils:
    - {ordinal: 0, grid_rows: {2: [], 3: [], 4: []}}
```

上例中，蓝方精准射手的经验从 `12/650` 增至 `170`，拦截器被摧毁，早先回合空投的护盾被击破。红方弧光的经验从 `0` 增至 `40`，反应堆核心受损 `37` 点，本回合释放的黏性油弹仍完整留存第 `2`、`3`、`4` 号三个圆形油斑。示例省略了 `ticks` 和 `hash`，只校验战斗结局。

战斗文档对应[对局文档](match.md#1-回合间演进与覆盖率分类)中的一次战斗（`fight` 类迁移字段）。输入棋盘由 [`layout.md`](layout.md) 规定，轨迹内容哈希由 [`mcfr.md`](../mcfr/mcfr.md#内容哈希) 定义。

战斗文档将“纯净起始布局”与“战斗结局 `outcome`”严格解耦：`map`、`sides` 与 `structure_levels` 直接复用 [`layout.md`](layout.md) 的布局结构，不夹带任何结果字段；全部战后结果统一收口于根级按队伍组织的 `outcome`（`blue` / `red`）。它不记录每帧的演化过程，逐帧状态保存在 MCFR 录制文件中，本文档通过 `hash` 锚定该轨迹。至于战前核心血量存量与整局胜负判定，则归属 `state`/`match`，战斗文档不承载战前 `reactor_core`。无论 `source` 为何值，一份结构合法的战斗文档都是有效文档；但 `source: simulator` 仅代表模拟器自身的计算产物，**永远不可作为权威回归钉住（pin）夹具**（权威基准哈希须来源于 `source: game` 真实参考执行）。

---

## 与布局的投影关系

战斗文档由纯净布局字段与独立 `outcome` 字段组成，存在零转换的投影还原映射：

```text
layout = project(fight)
```

- **投影规则**：剥离根级 `source`、`outcome`、`asserts`、`ticks`、`hash`；其余字段（`game_build`、`map`、`seed`、`round`、`sides`、`structure_levels`）原样保留即得对应的布局文档。规范形式下战斗文档的投影结果仍是规范形式的布局文档。
- **输入与结局展开形态**：
  - 输入侧：`sides.<slot>.tactics` 支持 [`layout.md#展开形态mechcore-format---expanded-与-convert---to-layout---expanded`](layout.md#展开形态mechcore-format---expanded-与-convert---to-layout---expanded) 所定义的随机落点释放技能 `sub_effects` 展开（通过 `mechcore convert --to fight --expanded` 或 `mechcore format --expanded` 导出）；
  - 结局侧：`convert --to fight --expanded` 与 `rpc simulate` 同时输出[展开战果](#展开战果expanded)（全量编队与实体生命/伤害/击杀/得分/阵亡帧统计、`summons`/`towers`/`constructions` 及全量护盾/拦截器/导弹/油田明细）；`mechcore format --expanded <fight>` 规范化并保留既有展开 `outcome`（不自动运行战斗补全紧凑 `outcome`），而无参数 `mechcore format <fight>` 会将展开 `sub_effects` 与展开 `outcome` 一并收缩为紧凑规范形式。
- **双向严格校验**：若 `project(fight)` 无法通过布局合法性校验，则整份战斗文档无论 `outcome` 为何一律拒绝；反过来，`kind: layout` 文档若夹带 `outcome` 或任何战斗结果字段，直接按布局未知字段拒绝（仅凭顶层 `kind` 即可在解析前区隔两类文档）。
- **`seed` 必填语义**：在 `layout` 中 `seed` 为可选默认参数，但在 `fight` 中 **`seed` 必填**——因为每一份战斗结局都是特定种子下的结果。
- **场内新生对象不入紧凑结算**：战斗过程中由技能或机制临时生成的单位在初始布局中不存在条目，因此在紧凑结算形态下不对其记录独立条目（其影响通过 `core_damage` 与 `hash` 覆盖）；在展开战果形态下则分别归入 `summons`（空投召唤技能）与 `dynamic_score`（虫卵、分裂、产卵等场内衍生单位）。

---

## 根级字段

除沿用自布局的根级字段（`game_build`、`map`、`seed`、`round`、`sides`、`structure_levels`，其中 `seed` 必填）外，战斗文档额外定义以下根级字段：

| 字段 | 要求 | 说明 |
| --- | --- | --- |
| `kind` | 必填常量 | 固定写作 `fight`（区别于 `layout`）。 |
| `seed` | 必填 `i32` | 本场战斗实际使用的非零随机种子。 |
| `source` | 必填枚举 | 执行并产出本结果的一方：`game` 或 `simulator`。 |
| `outcome` | 必填对象 | 本场战斗的双方结局（`blue` / `red`），见[结局段（`outcome`）](#结局段outcome)。 |
| `asserts` | 可选列表 | 对本次战斗录制的 SQL 断言及真机回答行（无断言时省略）。 |
| `ticks` | 可选正整数 | 本场战斗的逻辑总帧数（对应 MCFR 录制的 `tick_count`，须 `>= 1`）。 |
| `hash` | 可选字符串 | `<profile>:<result>` 形式的轨迹内容哈希，由 MCFR 中的 `hash_profile` 与 64 个小写十六进制字符组成的 `result_hash` 拼接而成。 |

### 执行来源 `source` 与轨迹校验

- **`game`**：由外部权威参考执行器运行并录制得到。它是实际行为的**权威证据**，也是回归钉住夹具的唯一合法来源。无论源自原始对局回放还是通过可选 `convert` 特性导出的单回合[外部回放](layout.md#外部回放导入导出)，只要对应同一场战斗并产出一致轨迹（含内容哈希），这两种来源均标记为 `game`（若二者产生分歧属于录制缺陷而非第二种语义）。
- **`simulator`**：由本仓库模拟器计算得出，用于记录模拟输出与对齐检查，不构成关于游戏行为的证据。

`source` 与对应 MCFR 录制的元数据 `producer`（[`mcfr.md#文件元数据`](../mcfr/mcfr.md#文件元数据)）保持一致；`hash` 本身不区分两者，因为对齐的场景下双端对同一场战斗生成相同的时间线。

校验一份战斗文档时（见 [`verify`](../mechcore/cli.md#verify)），校验器以文档声明的 `seed` 运行 `project(fight)`，随后逐项比对 `outcome`、`asserts`（若存在）以及 `ticks` 与 `hash`（若存在）。

`ticks` 与 `hash` 必须**成对出现或同时省略**：省略二者意味着仅检验战斗结局与断言而不钉住逐帧轨迹；同时写出时，校验器要求 `ticks >= 1`、`<profile>` 为十进制剖面编号且 `<result>` 恰好为 64 位小写十六进制字符（剖面兼容性按 [`mcfr.md#内容哈希`](../mcfr/mcfr.md#内容哈希) 检查）。

---

## 结局段（`outcome`）

`outcome` 包含 `blue` 与 `red` 两个阵营结局对象，每个对象按以下结构组织：

| 字段 | 要求 | 说明 |
| --- | --- | --- |
| `core_damage` | 必填非负整数 | 敌方对本方反应堆核心造成的生命扣减量（包含 `0`，等于敌方战终存活编队、空投召唤、动态生成及转阵营幸存单位按规则包分值汇总的最终得分）。 |
| `score` | 仅展开形态必填非负整数 | 本方最终核心得分总计（恒等于对方 `core_damage`）。 |
| `dynamic_score` | 仅展开形态必填非负整数 | 本方自有场内动态生成单位（非 `battle_skills` 空投）的存活得分。 |
| `turned_score` | 仅展开形态必填非负整数 | 战终存活在本方的敌方被黑客转换单位的得分之和。 |
| `units` | 可选列表 | 编队战后经验结果列表：`{index, exp}`（展开形态另含存活/生命/得分/战斗统计/阵亡帧）。 |
| `summons` | 仅展开形态可选列表 | 本方空投召唤战场技能的全量统计与存活/阵亡帧明细。 |
| `towers` | 仅展开形态必填两项 | 本方 `[energy_tower, research_center]` 战终存活、生命与摧毁帧。 |
| `constructions` | 仅展开形态可选列表 | 本方各建筑（如 `defensive_wall`、炮台）的分节存活、生命、伤害与击杀统计。 |
| `shields` | 可选列表 | 统一护盾结果列表（合并装置 `shield` 与战场技能 `shield_airdrop`）：`{source, index\|ordinal, retained}`（展开形态另含 `energy`/`max_energy`/`destroyed_tick?`）。 |
| `interceptors` | 可选列表 | 反导拦截器结果列表（对齐 `contraptions` 中 `interceptor`）：`{index, retained}`（展开形态另含 `hp`/`max_hp`/`destroyed_tick?`）。 |
| `missiles` | 可选列表 | 哨兵导弹结果列表（对齐 `contraptions` 中 `missile`）：`{index, retained}`（展开形态另含 `status`/`triggered_tick`/`resolved_tick`/`target`/`damage_real`/`kills`）。 |
| `oils` | 可选列表 | 本回合新释放 `sticky_oil_bomb` 的跨回合油田留存结果：`{ordinal, grid_rows?, retained?}`。 |

### 编队经验（`units`）

- `index` 必须引用本方 `layout.units` 中已声明的编队 `index`，不得重复；
- `exp` 为该编队战后最终经验值（战后向零整数截断），须满足不变式 **`before <= exp <= max`**，其中 `before` 为本方布局中该编队的起始 `exp.current`（省略时为 `0`），`max` 为当前加载 [`ModPack`](../modpack/pack.md) 单位配置中该单位当前等级（`1..=9`）的满槽经验上限；
- 规范形式采用稀疏表示：**当且仅当战后经验有增长（`exp > before`）时写出**；缺席表示战后经验与开局一致（`exp == before`）。列表按 `index` 严格升序排列。

### 统一护盾（`shields`）

将可跨回合留存的两类战场护盾统一收口到 `shields`，以二值枚举 `source` 区分来源：

- `source: contraption`：必须且仅填写 `index`（引用本方 `layout.contraptions` 中 `name == shield` 的条目）；
- `source: battle_skill`：必须且仅填写 `ordinal`（0-based 下标，引用本方布局 `tactics` 中滞留 `shield_airdrop` 或本回合释放 `shield_airdrop` 条目）；
- `retained` 默认值为 `true`，仅在战后未留存（战中被击破或空投护盾在战斗结束前未落地）时显式写作 `retained: false`。规范形式仅列出 `retained: false` 的条目，先按 `source`（`contraption` 在前、`battle_skill` 在后），同源内按 `index` / `ordinal` 严格升序排列；无条目时省略 `shields`。

### 反导装置与哨兵导弹（`interceptors`、`missiles`）

- `interceptors[].index` 必须引用本方 `layout.contraptions` 中 `name == interceptor` 的条目，`missiles[].index` 必须引用 `name == missile` 的条目，均不得重复；
- `retained` 默认值为 `true`；规范形式仅列出战后未存留（`retained: false`）的条目，按 `index` 严格升序排列；无条目时省略对应列表。

### 新释放油田留存（`oils`）

仅用于承载本回合新释放的跨回合线式油田技能（`deployment.shape.type == "line"`、`effect.category == "terrain"`、`effect.kind == "oil"` 且 `effect.rounds == 2`，标准 1v1 中为 `sticky_oil_bomb`）之跨回合油田交接（滞留油田处于其第二且最后一回合，战后必不留存，不出现在 `oils` 中）：

- `ordinal`（0-based 下标）必须引用本方布局 `tactics` 中本回合释放的跨回合线式油田条目，不得重复；
- `grid_rows` 遵循 [`layout.md`](layout.md#滞留条目) 中按源技能 `count`（`0..count`）与半径推导出的 5 米圆格位掩码格式（标准 1v1 `sticky_oil_bomb` 为 `0..=6` 七点映射与 `12 × 12` 位掩码）；
- `retained: false` 表示全部油斑无一存留（例如全部被提前清除）；**`retained: false` 与非空 `grid_rows` 严格互斥**；
- 在**紧凑规范形式**下，若某条释放油弹战后全部圆点完整无裁切留存（`retained == true` 且归一化后 `grid_rows` 为空），则省略该条目；在**展开战果形式**下，每条释放跨回合线式油田均稠密写出并显式标出 `retained: true | false`。列表按 `ordinal` 严格升序排列，紧凑模式下无条目时省略 `oils`。

### 展开战果（`expanded`）

当通过 `convert --to fight --expanded` 或 `rpc simulate`（`"outcome"` 预设）输出展开战果时，双方 `outcome.{blue, red}` 须完整且一致地展开（不得两侧混用紧凑/展开或在同一条列表内夹杂局部展开字段）：

- **不冗余复制静态规则字段**：成员数（`rules.units.<name>.formation.members` / `rules.tactics.<name>.effect.max_count`）与建筑节数（`rules.structures.<name>.segment_offsets.len()`）属静态配置，由消费者经 [`rules`](../mechcore/rpc.md#rules请求) 获取，不写入 `outcome`。
- **阵营总分与归因对齐**：
  - `score`：本方最终核心得分总计（非负整数），恒等于对方 `core_damage`（`blue.score == red.core_damage`、`red.score == blue.core_damage`）；
  - `dynamic_score`：本方自有动态生成单位（非 `battle_skills` 空投，如产卵、分裂、复活召唤等）存活贡献的得分；
  - `turned_score`：战终存活在本方的**敌方被黑客转换单位**所贡献的得分之和（保证 `side.score == sum(side.units[].score) + sum(side.summons[].score) + side.dynamic_score + side.turned_score`）；
  - 每支己方初始编队与空投召唤的 `turned_score` 则统计“本单位存活在敌方阵营并加给对方核心伤害的分值”（仅在 `alive_turned > 0` 时非零），便于逐单位追踪归因；
- **全量初始编队统计（`units`）**：对本方 `layout.units` 中每支编队稠密输出 `{index, exp, alive, alive_reborn, alive_turned, score, turned_score, hp, max_hp, damage, damage_real, damage_taken, kills, death_ticks, rebirth_death_ticks?, reborn_death_ticks?}`：
  - `alive` / `alive_reborn`：战终仍留在原始阵营存活的成员数与其中发生过重生的成员数（`alive_reborn <= alive`）；
  - `alive_turned`：战终时因阵营转换（黑客控制）而存活在敌方阵营的成员数（`alive_turned <= death_ticks.len() + reborn_death_ticks.len()`）；
  - `hp`：战终留在原始阵营存活成员的当前生命总和（`alive == 0` 时为 `0`）；
  - `max_hp`：编队内各成员在其**最后一个有效帧**（存活者取终局快照，阵亡者取其生前最后一帧，未进入任何存活快照的技能召唤物取身份清单的 `initial_max_life`，落地即亡时包含入场加成）上的 `life.maximum` 之和（完整反映机械进化等帧内最大生命成长）；
  - `damage` / `damage_real` / `damage_taken` / `kills`：取该编队对应原始阵营 `Formation` 统计（不含转投敌方后的友军伤害）；
  - `death_ticks`、`rebirth_death_ticks`（空时省略）与 `reborn_death_ticks`（空时省略）：三组互斥升序帧号列表，无冗余刻画成员在原始阵营的每次核心质量损失事件：
    - `death_ticks`：未曾在原始阵营完成重生即永久退出原始阵营的成员末次帧号（含永久阵亡帧、未完成重生读条即战终的死亡帧及直接转投敌方帧，单条代表 `1.0` 完整质量损失）；
    - `rebirth_death_ticks`（空时省略）：曾在原始阵营处于重生后存活状态的成员之首次非致命死亡帧号（单条代表 `1 - r_rebirth = 0.75` 质量损失）；
    - `reborn_death_ticks`（空时省略）：曾在原始阵营处于重生后存活状态、随后再次永久阵亡或转投敌方的成员末次退场帧号（单条代表剩余 `r_rebirth = 0.25` 质量损失）；
    - 恒满足两条闭合不变式：`alive + death_ticks.len() + reborn_death_ticks.len() == count` 与 `rebirth_death_ticks.len() == alive_reborn + reborn_death_ticks.len()`（若某成员先被敌方黑客转换、后在敌方阵营阵亡重生且未再回到原始阵营，其原始阵营质量已在转换帧一次性归零，记入 `death_ticks` 而不计入后两项；若战终存活于敌方，其 `turned_score` 按 `0.25 × 0.25 = 1/16` 系数计分）；
- **全量空投召唤技能（`summons`）**：对本方布局 `tactics` 中每条空投召唤释放技能稠密输出 `{ordinal, spawned, alive, alive_reborn, alive_turned, score, turned_score, hp, max_hp, damage, damage_real, damage_taken, kills, death_ticks, rebirth_death_ticks?, reborn_death_ticks?}`（`spawned` 为实际生成的单位数，支持提前结束战斗导致的 `spawned == 0` 或未满额投放；三组帧列表遵循与 `units` 相同的两条不变式，总数对齐 `spawned`）；
- **固定双塔状态（`towers`）**：固定输出 `[energy_tower, research_center]` 两条 `{name, alive, hp, max_hp, destroyed_tick?}`，其中 `max_hp` 取自塔建筑最后一个有效帧；
- **全量建筑统计（`constructions`）**：对本方每座 `layout.constructions` 稠密输出 `{index, alive_segments, hp, max_hp, destroyed_ticks, damage, damage_real, damage_taken, kills}`（`max_hp` 取各节最后一个有效帧之和）；
- **稠密护盾与拦截器明细（`shields`、`interceptors`）**：
  - `shields` 包含全部开局护盾装置（`shield`）、滞留护盾（`Standing::Shield`）及本回合 `shield_airdrop` 释放条目，每项附 `{energy, max_energy, destroyed_tick?}`。凡开局或战中已落地且战斗结束时仍有剩余能量者（`energy > 0`，`destroyed_tick` 省略），均跨回合留存并在下回合回满能量（`retained: true`）；战中被击破归零者记 `retained: false, energy: 0, destroyed_tick: <tick>`；落地即破且全程无快照的护盾取身份清单的 `initial_max_energy` 作为上限；未在战斗结束前落地的空投护盾记 `retained: false, energy: 0, max_energy: 0`（`destroyed_tick` 省略）；
  - `interceptors` 包含本方全部 `interceptor`，每项附 `{hp, max_hp, destroyed_tick?}`；
- **稠密哨兵导弹明细（`missiles`）**：包含本方全部 `missile`，按触发与归宿区分：
  - 未触发留存：`{index, retained: true, status: untriggered}`；
  - 已发射消耗：`{index, retained: false, status: hit|intercepted|absorbed|in_flight, triggered_tick, resolved_tick?, target, damage_real, kills}`；其中 `target` 指向锁定敌方实体，写作 `{unit: <index>}`、`{summon: <ordinal>}`、`{construction: <index>}`、`{interceptor: <index>}` 或 `{dynamic: <unit_name>}`。

---

## 录制断言（`asserts`）

战斗结局说明了战斗交接给下一回合的状态，内容哈希钉住了精确轨迹，但二者均未直白阐明“某份测试夹具究竟旨在证明哪条机制结论”。`asserts` 用于显式声明并固化对战斗录制过程的机制断言：

```yaml
asserts:
- sql: |-
    SELECT tick, target__kind, target__id, amount
    FROM events
    WHERE type = 'damage' AND source__kind IS NULL AND tick = 63
    ORDER BY ordinal
  rows:
  - [63, building, 5, 3000]
  - [63, building, 6, 1112]
```

| 字段 | 含义 |
| --- | --- |
| `sql` | 查询语句，语法与表结构同 [`mechcore query`](../mechcore/cli.md#query) 一致 |
| `rows` | 真机录制对该查询返回的结果行（逐行列表，单元格类型同 `query` 输出）；在真机实录前省略 |

校验断言时，校验器对被测战斗产生的录制执行同一条 `sql` 并严格比对返回行。断言既可按 `tick` 精确绑定（如上例），也可以只聚焦事件因果顺序或数值总和（不选入 `tick`），从而与轨迹哈希形成互补：当不相关的规则调整导致全局 `hash` 变动时，未受影响的机制断言依然屹立，具体失败的断言会直接点出哪条机制性质发生了偏移。

`rows` 只能由真机录制写入，手写断言只提供 `sql` 而不预填 `rows`，在未经真机实录回填前不会标记为已通过校验。

---

## 规范形式

战斗文档处于规范形式，当且仅当其投影 `project(fight)` 处于布局规范形式，`outcome` 按对应模式（紧凑或展开）的归一化与排序规则整理完成（当任意一方 `tactics` 因规范化发生重排时，同步重映射本方 `shields`/`summons`/`oils` 的 `ordinal` 以及对侧 `missiles[].target.summon` 的 `ordinal`），且满足以下顺序与省略规则：

- **根级字段顺序**：`kind` → `source` → `game_build`（与当前加载 `ModPack` 的 `compat_build` / `pack_version` 不同时写入，见 [`pack.md`](../modpack/pack.md#内容指纹与版本匹配)）→ `map` → `seed` → `round` → `sides` → `structure_levels` → `outcome` → `asserts` → `ticks` → `hash`；
- **`outcome` 阵营内字段顺序**：`core_damage`（恒显式写出，含 `0`）→（仅展开形态：`score` → `dynamic_score` → `turned_score`）→ `units` →（仅展开形态：`summons` → `towers` → `constructions`）→ `shields` → `interceptors` → `missiles` → `oils`；空列表省略；
- **紧凑形态下的稀疏省略**：`units` 省略经验未增长的编队；`shields` / `interceptors` / `missiles` 省略 `retained: true` 的条目；`oils` 省略 7 点完整无裁切留存的条目（展开形态则上述实体全部稠密写出）；
- **格式化折叠与保留**：无参数 `mechcore format` 将展开的 `sub_effects` 与展开 `outcome` 一并收缩为紧凑规范形式；`mechcore format --expanded` 保留既有展开 `outcome` 并同步重算确定性展开字段；`mechcore verify` 对紧凑文档校验紧凑结局，对展开文档校验全部展开战果字段。

在 YAML 拼写规范上，内嵌布局与 `outcome` 均沿用 [`match.md#规范形式`](match.md#规范形式) 的统一三条排版规则（每条列表项为单行 `flow` 写法；若某方 `outcome` 仅含 `core_damage` 等标量字段则折叠为单行 `{core_damage: 0}`）；`asserts` 保持声明顺序且先 `sql` 后 `rows`：`sql` 使用字面块（`|` / `|-`）精确保留换行与前导空格（仅当包含会被字面块规范化改写的控制字符时改用转义引号字符串），每个 `rows` 结果行写作单行 flow 序列，已录制但结果为空集时写 `rows: []`，尚未录制时省略 `rows`。

---

## 排除字段

| 排除内容 | 排除原因 |
| --- | --- |
| `winner` | 单场战斗可能平局；胜负由各阵营核心剩余血量与 `core_damage` 决定 |
| 战前起始 `reactor_core` | 战斗文档与布局专注于单回合战斗演算与 `core_damage` 结算，不独立判定对局终结；核心血量归属 `state` 与 `match` |
| 录制文件中的逐帧状态流 | 战斗文档只表征结局；过程路径由录制文件与 `hash` 承载 |
| 外部诊断探针（sidecar probes） | 存放于 MCFR 之外的旁路目录，用于解释机制调试过程而非战斗规则输出，不进入哈希 |
| 录制本身的构建信息 | 布局自带 `game_build` 声明所依据的规则包兼容构建版本；读取器校验其与当前加载 `ModPack` 一致，不匹配直接拒绝 |

---

## 待决问题

无。
