# 军官（Officers）

军官（`ConfigDataContainer.officerDatas`）在布局或状态文档的 `officers` 列表中以官方英文名的蛇形拼写记录（完整名称与中英对照见 [docs/terminology/officers.md](../terminology/officers.md)）。军官的战斗内属性修正见 [officer_effects.md](officer_effects.md)，增援发牌机制见 [reinforcements.md](reinforcements.md) 与 [reinforce_items.md](reinforce_items.md)。

## 归属、发放与随机流

- **ID 同构**：军官 ID 即授予它的增援卡 ID（无二次映射）。军官可附带发放指挥官技能（写入 `battle_skills`）、装备或单位小队，但不额外写入 `officers`。
- **生效回合（`activeRound`）**：`activeRound` 列出的是对局绝对回合号（非持有后相对回合）。`activeRound` 为空的军官在选取卡牌瞬间立即执行一次性发放（如 Mass-Produced 装备军官 `10524`–`10526` 选卡当即入库 3 件装备），快照恢复时不重复触发。
- **按回合抽发装备**：开局专家 Secondary Equipment Expert（`10015`）每回合从其 4 件候选中抽发 **1 件**（消耗玩家个人随机流 `Player.random`，该流由玩家种子初始化一次且标准对局中无其他消费者；未佩戴的装备留在库存）。

## 标准 1v1 分类

- **开局专家（`scope = 2`）**：第 0 回合开局选用，核心血量调整见 `officers.*.opening_reactor_core`。
- **普通增援军官（`scope = 1`）**：由普通增援池发出；其中正 `typeID` 者为单位改造类军官，按单位分组以单代表入池并受 `SupplyPercent` 条件刷新。
- **研究中心蓝图等级（`20300`、`20301`、`20310`、`20311`）**：归属 `blueprints` 字段管理，不写入 `officers`。
- **单位回合补给军官（`50008`–`50013`）**：对应 `UnitReinforceRoundPool.supplyReinforceID` 的补给卡，不具名也不写入 `officers`。
- **槽位特例**：
  - **Additional Deployment Slot（`10004`）**：自选取当回合起每回合商店购买上限 +1（基础为 2 次 + 每份持有 +1）。
  - **Equipment Expansion（`10540`）**：`equipmentCountChangeValue = 1`，将全部编队的装备槽从 1 增至 2（见 [equipment.md](equipment.md)）。

## 锚点

- 军官回合生效与即时发放：`OfficerSystem.ActiveOfficerEffect`、`OfficerData.IsActiveRound`、`OfficerData.IsActiveRoundEmpty`、`OfficerData.activeRound`、`SystemOfficerController.PerformOfficerEffect`、`ReinforcementSystem.AddReinforceItem`、`OfficerEffectMask.All`
- 随机抽发与玩家随机流：`SystemOfficerController.PerformOfficerRoundEffect`、`OfficerData.randomEquipment`、`Player.random`、`Player.Init`、`Player.RefreshRandom`、`RanState.math_randomseed`
- 分类与装备槽扩展：`OfficerData.typeID`、`OfficerData.equipmentCountChangeValue`

## 未确立

- Additional Deployment Slot 的每回合购买计数函数未在反编译中追踪，目前依据历史语料规律。
- `RandomElementSync` 为泛型方法无法直接反编译具体指令；对 4 项列表而言常见掩码映射一致，语料无法区分具体实现。
- 训练场模式下 `Player.random` 使用的实际种子来源未确立。
