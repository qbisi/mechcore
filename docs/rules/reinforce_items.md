# 增援卡牌（Reinforcement Cards）

自第 2 回合起，对局每回合向双方发出相同的四张增援卡，双方各选一张（或放弃）。本规则说明五类卡牌的归属、定价与入池过滤；发牌随机逻辑见 [reinforcements.md](reinforcements.md)，配置表位于 [`catalogs/`](../../catalogs/README.md)。

## 五类卡牌

| 类型 | 选取后的状态变更 | 目录位置 |
| --- | --- | --- |
| 指挥官技能 | 技能加入 `battle_skills` 面板 | `commander_skills.*.card` |
| 装备 | 装备加入库存 `equipments` | `equipments.*.card` |
| 军官 | 军官加入 `officers` | `officers.*.card` |
| 单位增援 | 发放指定单位小队到棋盘 | `unit_reinforcements` |
| 开局队伍（Advance team） | 第 0 回合开局选择（初始部队或专家军官） | `advance_teams` 与 `officers.*.opening_reactor_core` |

前三种卡牌的卡 ID 即所授予对象的 ID（无二次映射）。单位卡的 ID 仅标识卡牌本身，其配置行指定单位类型、小队数量、到达等级与生效回合（且每张卡只发一种单位）。

## 开局选择与定价

- **开局（第 0 回合）**：`BattleInfo.EnableAdvanceTeam` 启用时（标准排位启用，训练场不启用），每方选择一项初始部队或开局专家军官；两者均不消耗补给，而是按 `AdvanceTeamData.reactorCore` 调整初始核心血量。
- **卡牌定价**：卡牌自带非负 `supply` 时按自带价计费，为 `-1` 时回退到其等级价格 `reinforceItemPrices`（目录 `constants.economy.reinforce_levels`）。

## 不会进入卡池的卡牌

两项字段共同过滤标准 1v1 增援卡池：

- **`limitedScene`**：非空且不含标准 1v1 场景的卡牌不入池；空列表表示不限模式（例如 Field Recovery）。
- **`scope`**：仅对指挥官技能、装备与军官三类生效（单位卡与开局队伍使用各自独立的 `scope` 值）。以下两类不会由普通增援池发出：
  - **蓝图授予的指挥官技能**（如 Sticky Oil Bomb、Field Recovery、Mobile Beacon、Interference Beacon），仅能通过激活对应蓝图获得；
  - **开局专家军官**以及非标准池军官（如 Giant Hunter、Giant Slayer）；开局专家仍保留在 `officers` 目录中以便结算其经济折扣。

## 军官的持续经济效果

军官是唯一在入场后持续影响对局经济的卡牌（`officers.*.economy`），包括：指定单位的购买/解锁/升级折扣或全局科技研发折扣、每回合/首回合/一次性补给收入、附带发放的技能/装备/开局小队，以及每回合商店购买次数修正（`OfficerData.shopBuyCount`，如 Mining Outpost 的 `-1`，下限为 0）。

## 锚点

- 卡牌定价、池归属与模式过滤：`ReinforceItemData.supply`、`ReinforceItemPrice.price`、`ReinforceItemData.scope`、`ItemData.limitedScene`
- 开局开关、核心血量调整与军官购买次数修正：`AdvanceTeamData.reactorCore`、`BattleInfo.EnableAdvanceTeam`、`OfficerData.shopBuyCount`

## 未确立

- 仅凭 `scope` 字段单独决定全部入池边界尚未在非标准值样本上完整覆盖（单位卡与开局队伍本身即持不同 `scope`）。
