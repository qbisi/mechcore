# 文档版本迁移规范（Migrate）

## 范围

本契约定义 `mechcore migrate` 命令及其底层纯静态跨版本文档迁移规则，以及 `format`、`convert`、`verify` 与 `mechcore-engine` 面对与当前加载 [`ModPack`](../modpack/pack.md) 的 `compat_build`（缺省为 `pack_version`）不一致的旧构建文档时的职责分工：

- `mechcore migrate` 命令行入口、操作数、选项与结构化诊断报告（`MigrationReport`）；
- `layout` 与 `match` 两类历史版本输入文档到当前加载规则包版本（`pack_version` / `compat_build`）的纯静态迁移语义；
- 实体重命名表（`compat/aliases.yaml`）与在 `modes/<mode>/reinforcements.yaml` 中以 `retired: true` 标记的退役增援卡在迁移及读取中的作用边界；
- 历史 `match` 回合动作在新版本补给价格上调时的开局补给补足策略（同时适用于 `migrate`、`convert` 与 `mechcore-engine` 内存时间线适配）；
- 错误分类与拒绝条件。

与兄弟契约的分工：

- [`cli.md`](cli.md)：定义全局命令语法、退出码、`verify`、`convert`、`format` 等主命令表面；
- [`pack.md`](../modpack/pack.md)：定义 `ModPack` v2 容器、规则目录树（`rules/`）、兼容表（`compat/aliases.yaml`、`compat/native_ids.yaml`）与 `compat_build` 版本匹配规则；
- [`layout.md`](../document/layout.md)、[`fight.md`](../document/fight.md)、[`match.md`](../document/match.md)、[`state.md`](../document/state.md) 与 [`action.md`](../document/action.md)：定义当前加载规则包下各类文档的规范结构与校验语义。

明确不在本契约范围内的内容：

- **不执行战斗模拟，也不改写战斗证据（`kind: fight`）**：`migrate` 是纯静态输入迁移命令，从不调用模拟器、不重算 `outcome`/`ticks`/`hash`，也不验证或重写 `asserts`。对 `kind: fight` 执行 `migrate` 一律按 `refused`（退出码 `3`）拒绝；若需以当前模拟器重新演算某个历史 `fight` 的起始布局，使用 `mechcore convert <fight.yaml> --to fight`（产出 `source: simulator`）；若需更新 `source: game` 的权威钉住夹具，须在新版本参考执行器上重新录制；
- **不恢复历史版本的战斗模拟一致性**：每次调用仅针对当前加载的单个 `ModPack`（及其叠层）执行校验与模拟，不内嵌或恢复旧版本战斗数值与旧版本发牌校验；
- **不兼容旧版 Base64url `tech_loadout` 位图**：`tech_loadout` 仅接受 `"full"` 或 `{unit: [tech, ...]}` 映射，不再解码或输出 Base64url 字符串；
- **不写盘多回合迁移对局，也不引入 `source: migrated`**：跨版本修改后旧对局的跨回合随机流、发牌与战斗衔接不再闭合，因此落盘迁移仅产出单回合截断 `kind: match`，并原样保留原对局的 `source`（`game` 或 `simulator`）；多回合只读时间线回放仅在 `mechcore-engine` 内存中按回合独立适配。

---

## 命令行入口

```sh
mechcore migrate <document.yaml> [--round <n>] [--write] [--expanded] [--report <path>]
```

各操作数与选项语义：

| 参数 / 选项 | 要求 | 说明 |
| --- | --- | --- |
| `<document.yaml>` | 必填 | 待迁移文档路径，按内容识别 `kind`，仅接受 `layout` 与 `match`；对 `fight` 及其他类型一律按 `refused`（退出码 `3`）拒绝，且绝不修改原文件。 |
| `--round <n>` | 可选整数 | 仅当输入为 `kind: match` 时合法（对 `layout` 传入按 `usage` 退出码 `2` 拒绝）。指定迁移第 `n` 回合（完整对局支持 `0`，截断对局支持流内存在的任意非终局回合）；省略时默认选取流中**最后一个非终局回合**（双方 `reactor_core > 0` 且未在之前回合因认输结束）。 |
| `--write` | 可选开关 | 将迁移结果原子写回原路径 `<document.yaml>`；省略时纯规范 YAML 输出到标准输出 `stdout`。若校验或规则检查失败，绝不修改原文件。 |
| `--expanded` | 可选开关 | 按展开形态写出结果（`match` 展开 `tech_loadout` 与 `mode_state.reinforce.pool`；`layout` 展开随机圆技能 `sub_effects`）。 |
| `--report <path>` | 可选路径 | 迁移成功后，将结构化 JSON 诊断报告（见[迁移诊断报告](#迁移诊断报告)）原子写入 `<path>`；保持 `stdout` 为纯 YAML 且 `stderr` 仅承载错误对象。迁移失败或拒绝时不写出报告文件。 |

所有输出均原样保留源文档顶部连续的 `#` 注释头块（同 [`format`](cli.md#format)）。

---

## 迁移诊断报告

传入 `--report <path>` 时，写出带 `schema` 的 JSON 对象（库级结构为 `mechcore_document::migrate::MigrationReport`）：

```json
{
  "schema": "mechcore.migrate-report",
  "source_build": "0.9.0",
  "target_build": "<pack_version>",
  "round": 1,
  "aliases_applied": [
    {"namespace": "equipments", "from": "small_amplifying_core", "to": "basic_amplifying_core"}
  ],
  "retired_entities": [],
  "dropped_techs": [
    {"side": "blue", "unit": "fang", "tech": "removed_old_tech"}
  ],
  "supply_top_up": {"blue": 50, "red": 0}
}
```

字段说明：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `schema` | 字符串 | CLI 报告固定为 `"mechcore.migrate-report"`。 |
| `source_build` | 字符串或 `null` | 源文档声明的 `build` / `game_build`；若源文档省略构建号则为 `null`。 |
| `target_build` | 字符串 | 迁移目标版本（当前加载 `ModPack` 的 `compat_build`，缺省为 `pack_version`）。 |
| `round` | 可选整数 | 仅迁移 `kind: match` 时存在，表示本次提取迁移的回合号；迁移 `layout` 时省略。 |
| `aliases_applied` | 对象数组 | 本次实际触发改写的实体别名列表（去重排序），每项包含 `namespace`、`from`、`to`。 |
| `retired_entities` | 字符串数组 | 本次迁移识别并保留的退役实体名称（来自 `modes/<mode>/reinforcements.yaml` 中 `retired: true` 的增援卡，去重排序）。 |
| `dropped_techs` | 对象数组 | 从双方 `tech_loadout` 滤除的当前版本已删科技（去重排序），每项包含 `side`、`unit`、`tech`。 |
| `supply_top_up` | `{blue, red}` | 为使当回合其余均合法的动作序列在新价格下通过而精确补足的双方开局 `supply` 最小缺口（`layout` 或未触发补足时均为 `0`）。 |

---

## 跨版本兼容表

规则包通过 [`ModPack` v2](../modpack/pack.md) 中两项跨版本兼容机制承接历史文档：

1. **实体别名表（`compat/aliases.yaml`）**：按中性实体命名空间（`units`、`technologies`、`variants`、`equipments`、`perks`、`legacy_specialists`、`tactics`、`structures`、`contraptions`、`facility_upgrades`、`facility_actions`、`starters`）记录历史蛇形英文名到当前规则包规范名（含旧扁平专家名向 `<unit>.<variant>` 的迁移映射）的转换（支持传递链归约）。普通当前版本严格解析不启用别名，仅在 `migrate` 以及 `convert` / `mechcore-engine` 读取旧版本文档时触发映射。
2. **退役增援卡标记（`modes/<mode>/reinforcements.yaml` 中 `unit_cards[].retired: true`）**：保留已从当前版本正常 1v1 增援发牌池移除、但机制与效果仍可在当前引擎执行的退役单位增援卡。这些条目保留于规则目录与命名表中，使历史残局中的 `mode_state.reinforce.offers`、`choose_reinforce_item` 与已持有实体继续合法运行，但**绝不进入**当前版本的正常 1v1 发牌池（`Dealer`）。

---

## 两类文档的迁移语义

### 1. `layout` 迁移

1. 对 `sides.<slot>` 下全部实体名字段（单位、命名修正 `modifiers`、单位改型 `variants`、装备、科技、战术 `tactics`、建筑、装置）执行 `compat/aliases.yaml` 规范化映射，将旧版 `modifiers` 中属于战斗单位改型的条目自动迁入 `variants.<unit>`（拒绝重复、纯经济改型或与现有 `variants` 冲突），并刷新单位 `exp` 上限；
2. 将 `game_build` 更新为当前加载 `ModPack` 的 `compat_build`（缺省为 `pack_version`；按规范形式省略 `game_build`）；
3. 经当前规则包的布局解析器与静态布局编译器全量校验，通过后以规范形式（或 `--expanded`）写出。

若出现既不在当前规则包数据分片也不在别名表/退役表中的实体，或布局违反当前规则包部署合法性（如足迹碰撞、槽位超限），按 `refused` 拒绝。

### 2. `match` 迁移（单回合截断残局 + 当回合动作验证）

将源对局裁剪并迁移为当前加载规则包版本的**单回合截断对局（`kind: match`）**，仅保留对局头文件、目标回合 `kind: state` 以及（若源对局该回合存在决策段）该回合双方 `kind: action`，丢弃其余回合与终局 `result` 段：

1. **回合选取**：指定 `--round <n>` 时定位该回合（不存在或已终局即任一方 `reactor_core <= 0` 按 `refused` 拒绝）；未指定时取流中最后一个非终局回合（全流无非终局回合则拒绝）。
2. **头文件迁移**：将 `build` 更新为当前加载 `ModPack` 的 `compat_build`（缺省为 `pack_version`），原样保留 `source`（`game` 或 `simulator`）、`reinforce`、`max_round`、`map_id`、`seed` 与双方 `name`/`elo_score`；对双方 `tech_loadout` 应用单位与科技别名映射并滤除当前规则包已移除的科技条目（记录至 `dropped_techs`，不接受 Base64url 位图）。
3. **目标回合状态迁移**：
   - 将旧版根级 `reinforce_pool`、`reinforce_offers` 移入 `mode_state.reinforce.pool` 和 `mode_state.reinforce.offers`，拒绝同一字段新旧写法并存。一般读取入口仅接受新结构。
   - 对全量实体名字段应用 `compat/aliases.yaml` 映射，将旧版阵营 `officers` 按身份拆分为 `perks` 与 `variants`（拒绝新旧字段并存冲突及无法映射的实体并给出具体路径），将旧版 `reinforce_offers` 中 `type: officer` 迁移为 `type: perk` / `type: variant`（改型使用 `<unit>.<variant>`），并认可 `modes/<mode>/reinforcements.yaml` 中标记 `retired: true` 的退役增援卡；
   - `mode_state.reinforce.offers`：活跃卡按当前规则包刷新 `cost`；退役卡保留 `modes/<mode>/reinforcements.yaml` 中对应条目的价格与展开参数；
   - `mode_state.reinforce.pool`（当 `reinforce: true` 且 `round >= 1`）：按当前加载规则包的初始普通增援池 `initial(seed)` 执行容错投影——将 `removed` / `added` 经别名映射并过滤掉退役或无效卡后，收敛到当前初始池（`removed' = removed ∩ initial`，`added' = added \ initial`；若某 `added'` 与 `initial` 存在同互斥军官组冲突，优先保留 `added'` 并将 `initial` 中同组代表并入 `removed'`），确保还原出的活跃池满足当前规则包全部不变式；
   - `units[].exp`：按当前经验表刷新当前等级上限并将已获经验钳位至不超过新上限；`round: 0` 的 `offers[].core_modify` 按当前开局先遣队与专家表刷新。
4. **当回合动作校验与开局补给补足**：
   - 若源对局包含目标回合的 `kind: action`：对双方动作中的实体名应用 `compat/aliases.yaml` 映射，随后在迁移后的开局态 `state(R)` 上按当前加载规则包逐条校验（`round: 0` 校验选队索引与名称；`round >= 1` 经 `transition` 逐条执行）；
   - **补给不足自动补足**：在常规回合（`round >= 1`）按顺序校验某一方动作序列时，若仅因新版本价格上调导致当前步执行后 `supply < 0`（其余购买/解锁/装置次数限额、位置、前置与对象存在性均合法），则记录最小缺口（写入 `supply_top_up`）并同步**提高该方本回合开局 `state(R).<side>.supply`**，使整条动作序列在当前版本下以最小增幅合法通过；
   - 若出现非补给原因的非法动作（如单位/科技/技能已彻底删除、超过商店购买/解锁次数、坐标冲突或增援槽位越界），按 `refused` 拒绝并指出阵营与动作下标；
   - 动作全部合法后执行标准部署规范化，再经当前 `match` 布局投影编译校验，最后以规范形式输出。

单回合截断输出确保每份落盘对局都满足当前加载规则包的全部部署与投影不变式，避免跨回合伪造发牌流或引入新的 `source` 枚举值。

---

## 各命令面对旧 `build` 文档的行为分工

| 命令 / 组件 | `build == compat_build`（或省略） | `build != compat_build`（旧构建文档） |
| --- | --- | --- |
| `verify` | 按当前规则包与模拟规则严格验证 | **拒绝（`refused`）**：提示文档版本与当前加载 `ModPack` 不一致 |
| `format` | 完整语义校验与规范化输出 | **仅做纯语法规范格式化**（保留原 `build`、实体名与动作内容，格式化 `fight` 断言 SQL）；传入 `--expanded` 时 **拒绝**，提示改用 `migrate` |
| `migrate` | 对 `layout` 幂等校验并规范化；对 `match` 截取目标回合；**拒绝 `fight`** | 对 `layout` 与 `match` 执行纯静态迁移并产出当前规则包版本文档；**拒绝 `fight`**（指引使用 `convert --to fight` 重演算或参考执行器重录 `source: game` 夹具） |
| `convert` | 直接转换/投影/模拟 | 对 `layout`、`fight`（投影其起始布局，支持 `--to layout`/`mcfr`/`fight`）与 `match`（投影到 `layout`/`fight`/`mcfr`）复用本规范的静态迁移投影与开局补给补足 |
| `mechcore-engine` | `prepare_session` 准备回放会话 | 对 `layout`、`fight`（只读起始布局投影）与 `match`（只读内存多回合适配）复用本规范的迁移与逐回合补给补足（旧 `match` 跳过跨回合发牌校验，不落盘改写原文件） |
| `rpc` / `solve` / `arena` | 按当前加载 `ModPack` 执行 | **拒绝（`refused`）**：调用方应先经 `migrate` 迁移至当前规则包版本 |

---

## 错误分类

`mechcore migrate` 复用 [`cli.md#错误分类`](cli.md#错误分类) 的错误对象与退出码：

| 失败场景 | 错误 `kind` | 退出码 | 说明 |
| --- | --- | --- | --- |
| 未知选项、缺少文件路径、对 `layout` 传入 `--round` | `usage` | `2` | 命令行参数不合法 |
| `kind: fight` 或其他非 `layout`/`match` 文档、Base64url `tech_loadout`、目标回合不存在或已终局、含无法映射的已删实体、布局编译失败、`match` 动作因非补给原因非法 | `refused` | `3` | 规则或文档类型不满足，绝不修改原文件或写出报告 |
| 输入文件不可读、输出文件或 `--report` 路径不可写 | `failed` | `5` | 环境或 I/O 失败 |

---

## 待决问题

无。
