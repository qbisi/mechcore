# 文档版本升级规范（Upgrade）

## 范围

本契约定义 `mechcore upgrade` 命令及其底层跨版本文档迁移规则，以及 `format`、`convert`、`play`、`verify` 面对非当前 `GAME_VERSION` 旧构建文档时的行为分工：

- `mechcore upgrade` 命令行入口、操作数与选项；
- `layout`、`fight` 与 `match` 三类历史版本文档到当前 `GAME_VERSION` 的升级语义；
- 实体重命名表（`catalogs/aliases.json`）与移出正常 1v1 增援池但保留机制的退役增援卡表（`catalogs/retired.json`）在升级及读取中的作用边界；
- 历史 `match` 回合动作在新版本补给价格上调时的开局补给补足策略（同时适用于 `upgrade`、`convert` 与 `play`）；
- 错误分类与拒绝条件。

与兄弟契约的分工：

- [`cli.md`](cli.md)：定义全局命令语法、退出码、`verify`、`convert`、`play`、`format` 等主命令表面；
- [`layout.md`](../document/layout.md)、[`fight.md`](../document/fight.md)、[`match.md`](../document/match.md)、[`state.md`](../document/state.md) 与 [`action.md`](../document/action.md)：定义当前 `GAME_VERSION` 各类文档的规范结构与校验语义；
- [`catalogs/README.md`](../../../catalogs/README.md)：定义单版本静态目录分片与跨版本兼容表（`aliases.json`、`retired.json`）的组织方式。

明确不在本契约范围内的内容：

- **不恢复历史版本的战斗模拟一致性**：`mechcore` 仅内嵌当前 `GAME_VERSION` 一份静态目录与模拟规则，不保留旧版本战斗数值或旧版本发牌校验；
- **不兼容旧版 Base64url `tech_loadout` 位图**：`tech_loadout` 仅接受 `"full"` 或 `{unit: [tech, ...]}` 映射，不再解码或输出 Base64url 字符串；
- **不改写历史 `source: game` 真机钉住证据**：由模拟器重演算产生的升级版 `fight` 一律标注 `source: simulator`；若需针对新版本真机重新钉住夹具，须使用 `mechcore verify --backend game --update`。

---

## 命令行入口

```sh
mechcore upgrade <document.yaml> [--round <n>] [--write] [--expanded]
```

各操作数与选项语义：

| 参数 / 选项 | 要求 | 说明 |
| --- | --- | --- |
| `<document.yaml>` | 必填 | 待迁移文档路径，按内容识别 `kind`，仅接受 `layout`、`fight` 与 `match`；其余类型按 `refused`（退出码 `3`）拒绝。 |
| `--round <n>` | 可选整数 | 仅当输入为 `kind: match` 时合法（对 `layout` 或 `fight` 传入按 `usage` 退出码 `2` 拒绝）。指定迁移第 `n` 回合（完整对局支持 `0`，截断对局支持流内存在的任意非终局回合）；省略时默认选取流中**最后一个非终局回合**（双方 `reactor_core > 0` 且未在之前回合因认输结束）。 |
| `--write` | 可选开关 | 将升级结果原子写回原路径 `<document.yaml>`；省略时输出到标准输出 `stdout`。若校验或断言失败，绝不修改原文件。 |
| `--expanded` | 可选开关 | 按展开形态写出结果（`match` 展开 `tech_loadout` 与 `reinforce_pool`；`layout` 与 `fight` 展开随机圆技能 `sub_effects`，`fight` 若原本或经重演算展开 `outcome` 则保持展开）。 |

所有输出均原样保留源文档顶部连续的 `#` 注释头块（同 [`format`](cli.md#format)）。

---

## 跨版本兼容表

单版本引擎通过 [`catalogs/`](../../../catalogs/README.md) 中两份与构建解耦的兼容清单承接历史文档：

1. **实体别名表（`catalogs/aliases.json`）**：按实体命名空间（`units`、`technologies`、`equipments`、`officers`、`commander_skills`、`constructions`、`contraptions`、`blueprints`、`energy_tower_skills`、`advance_teams`）记录历史蛇形英文名到当前 `GAME_VERSION` 规范名的映射（支持传递链归约）。普通当前版本严格解析不启用别名，仅在 `upgrade` 以及 `convert`/`play` 读取旧版本文档时触发映射。
2. **退役增援卡表（`catalogs/retired.json`）**：保留已从当前版本正常 1v1 增援发牌池移除、但机制与效果仍可在当前引擎执行的增援卡（如退役单位增援卡或退役普通增援卡）。这些条目注入经济/命名与效果表，使历史残局中的 `reinforce_offers`、`choose_reinforce_item` 与已持有实体继续合法运行，但**绝不进入**当前版本的正常 1v1 发牌池（`Dealer`）。

---

## 三类文档的升级语义

### 1. `layout` 升级

1. 对 `blue` / `red` 下全部实体名字段（单位、军官、装备、科技、战场技能、能量塔技能、蓝图、建筑、装置）执行 `aliases.json` 规范化映射；
2. 将 `game_build` 更新为当前 `GAME_VERSION`（按规范形式省略 `game_build`）；
3. 经当前 `GAME_VERSION` 布局解析器与静态布局编译器全量校验，通过后以规范形式（或 `--expanded`）写出。

若出现既不在当前目录也不在别名表/退役表中的实体，或布局违反当前版本部署合法性（如足迹碰撞、槽位超限），按 `refused` 拒绝。

### 2. `fight` 升级

1. 对其起始布局字段执行与 `layout` 相同的 `aliases.json` 映射，并将 `game_build` 更新为当前 `GAME_VERSION`（规范形式省略）；
2. 将 `source` 改写为 `simulator`（标明结果来自当前模拟器重演算，不伪造 `source: game`）；
3. 以文档声明的 `seed` 调用当前模拟器重新模拟其投影布局，重算 `outcome`；若原文档携带 `ticks` / `hash`，则一并更新为本次模拟录制的 `tick_count` 与当前 `HASH_PROFILE` 内容哈希（原文档省略 `ticks` / `hash` 时保持省略）；若原文档采用展开 `outcome` 或指定了 `--expanded`，则输出对应展开战果；
4. **断言严格复核**：若原文档包含 `asserts`，在新模拟录制上逐条执行断言 SQL（并以 `syntaqlite` 规范化 SQL 文本）：
   - 任意一条 SQL 无法解析、执行失败，或查询返回的 `rows` 与原文档 `asserts[i].rows` 不一致时，**立即按 `refused`（退出码 `3`）报错并列出差异详情，绝不写出或覆写文件**；
   - 全部断言完全吻合时，输出升级后的规范 `fight` 文档。

### 3. `match` 升级（截断残局 + 当回合动作验证）

将源对局裁剪并升级为当前 `GAME_VERSION` 的**单回合截断对局（`kind: match`）**，仅保留对局头文件、目标回合 `kind: state` 以及（若源对局该回合存在决策段）该回合双方 `kind: action`，丢弃其余回合与终局 `result` 段：

1. **回合选取**：指定 `--round <n>` 时定位该回合（不存在或已终局即任一方 `reactor_core <= 0` 按 `refused` 拒绝）；未指定时取流中最后一个非终局回合（全流无非终局回合则拒绝）。
2. **头文件升级**：将 `build` 更新为当前 `GAME_VERSION`，保留 `source`、`reinforce`、`max_round`、`map_id`、`seed` 与双方 `name`/`elo_score`；对双方 `tech_loadout` 应用单位与科技别名映射并滤除当前目录已移除的科技条目（不接受 Base64url 位图）。
3. **目标回合状态升级**：
   - 对全量实体名字段应用 `aliases.json` 映射，并认可 `retired.json` 中的退役增援卡；
   - `reinforce_offers`：活跃卡按当前 `catalog` 刷新 `cost`（方案 A）；退役卡保留 `retired.json` 定义的价格与展开参数；
   - `reinforce_pool`（当 `reinforce: true` 且 `round >= 1`）：按当前 `GAME_VERSION` 的初始普通增援池 `initial(seed)` 执行容错投影——将 `removed` / `added` 经别名映射并过滤掉退役或无效卡后，收敛到当前初始池（`removed' = removed ∩ initial`，`added' = added \ initial`；若某 `added'` 与 `initial` 存在同互斥军官组冲突，优先保留 `added'` 并将 `initial` 中同组代表并入 `removed'`），确保还原出的活跃池满足当前版本全部不变式；
   - `units[].exp`：按当前经验表刷新当前等级上限并将已获经验钳位至不超过新上限；`round: 0` 的 `offers[].core_modify` 按当前开局先遣队与专家表刷新。
4. **当回合动作校验与开局补给补足**：
   - 若源对局包含目标回合的 `kind: action`：对双方动作中的实体名应用 `aliases.json` 映射，随后在升级后的开局态 `state(R)` 上按当前 `GAME_VERSION` 规则逐条校验（`round: 0` 校验选队索引与名称；`round >= 1` 经 `transition` 逐条执行）；
   - **补给不足自动补足**：在常规回合（`round >= 1`）按顺序校验某一方动作序列时，若仅因新版本价格上调导致当前步执行后 `supply < 0`（其余购买/解锁/装置次数限额、位置、前置与对象存在性均合法），则记录最小缺口并同步**提高该方本回合开局 `state(R).<side>.supply`**，使整条动作序列在当前版本下以最小增幅合法通过；
   - 若出现非补给原因的非法动作（如单位/科技/技能已彻底删除、超过商店购买/解锁次数、坐标冲突或增援槽位越界），按 `refused` 拒绝并指出阵营与动作下标；
   - 动作全部合法后执行标准部署规范化，再经当前 `match` 布局投影编译校验，最后以规范形式输出。

---

## 各命令面对旧 `build` 文档的行为分工

| 命令 | `build == GAME_VERSION`（或省略） | `build != GAME_VERSION`（旧构建文档） |
| --- | --- | --- |
| `verify` | 按当前目录与模拟规则严格验证 | **拒绝（`refused`）**：提示文档版本与 `GAME_VERSION` 不一致 |
| `format` | 完整语义校验与规范化输出 | **仅做纯语法规范格式化**（保留原 `build`、实体名与动作内容，格式化 `fight` 断言 SQL）；传入 `--expanded` 时 **拒绝**，提示改用 `upgrade` |
| `upgrade` | 按当前规则幂等校验并规范化（`fight` 重演算并复核断言；`match` 截取目标回合） | 按本规范执行完整升级迁移并产出当前 `GAME_VERSION` 文档 |
| `convert` | 直接转换/投影/模拟 | 对 `layout`、`fight` 与 `match`（投影到 `layout`/`fight`/`mcfr`）复用本规范的升级投影与开局补给补足；`match --to grbr` 要求完整当前版本对局（旧版本拒绝） |
| `mechcore-engine` | `prepare_session` 准备回放会话 | 对 `layout`、`fight` 与 `match` 复用本规范的升级与逐回合补给补足（旧 `match` 跳过跨回合发牌校验，按可玩回合独立升级推演） |
| `rpc` / `solve` / `arena` | 按当前单版本目录执行 | **拒绝（`refused`）**：调用方应先经 `upgrade` 迁移至当前 `GAME_VERSION` |

---

## 错误分类

`mechcore upgrade` 复用 [`cli.md#error-taxonomy`](cli.md#error-taxonomy) 的错误对象与退出码：

| 失败场景 | 错误 `kind` | 退出码 | 说明 |
| --- | --- | --- | --- |
| 未知选项、缺少文件路径、对 `layout`/`fight` 传入 `--round` | `usage` | `2` | 命令行参数不合法 |
| 非 `layout`/`fight`/`match` 文档、Base64url `tech_loadout`、目标回合不存在或已终局、含无法映射的已删实体、布局编译失败、`match` 动作因非补给原因非法、`fight` 模拟器拒绝或 `asserts` 不一致 | `refused` | `3` | 规则或断言不满足，绝不修改原文件 |
| 输入文件不可读、输出文件不可写、临时录制目录创建失败 | `failed` | `5` | 环境或 I/O 失败 |

---

## 待决问题

1. **离线批量训练样本（`problem` + `reference`）导出形态**：当需要把历史 `match` 批量导出为供模型训练的展开态 `problem` 与外层参考标签（含是否附带 `action_filter`、是否记录补给补足增量作为迁移诊断元信息）时，是作为 `upgrade` 的输出扩展还是独立导出命令提供，留待 `problem` 契约设计时定稿。
