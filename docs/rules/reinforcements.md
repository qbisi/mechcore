# 增援发牌（Reinforcement Dealing）

本规则覆盖标准 1v1 对局在[开局初始化](opening.md)之后的全部回合增援发牌。种子决定初始随机流与卡池；后续发牌还取决于双方场上单位、已解锁单位、已激活科技/军官及历史选牌。配置来源为 [`catalogs/reinforcements.json`](../../catalogs/README.md)（由 `mct pack catalog` 从构建导出）。

## 随机流与卡池生命周期

- 第 1 回合不发牌；第 2 回合起 `ReinforcementSystem.OnEnterDeployment` 沿用开局遗留的随机流（不重设种子），经 `ReinforcementRandomObject_Common.Generate` 发牌。
- 开局选定的单位增援回合排期（`UnitReinforceRoundPool`）决定当前回合走**普通增援**还是**单位增援**；单位增援回合跳过普通卡池刷新与抽取。
- 卡池按“等级升序、ID 升序”排列：
  - **普通池**（`scope = 1`，`limitedScene` 为空或含场景 `1`）：包含军官、指挥官技能与装备（1–5 级）。正 `typeID` 的军官按类型组仅派一名开局抽出的代表入池，其余变体作为替换池；`typeID = 0` 的军官及所有技能/装备各自独立入池。
  - **单位池**（`scope = 0`，同场景过滤）：按 `activeRound` 匹配当前单位增援回合。
- 选取不可重复卡（`!canRepeated`）会将其移出池并清空同正 `typeID` 组的剩余替换变体；放弃或选取可重复卡不改卡池。选牌与放弃均不消耗随机数。
- 卡池维护自开局起的变更日志 `(0, id)` 移除 / `(1, id)` 加入（刷新按等级和 ID 升序记录每次移除及紧随的替换；选牌按双方选择先后记录移除），回合快照在刷新前整份拷贝，回放恢复时重放日志并重排序。

## 普通增援

1. **条件刷新（`ReinforcePool.OnNewRound`）**：按等级和原始 ID 升序遍历池中全部军官，调用 `CheckReinforeCondition`：
   - `0 (None)`：恒通过；
   - `1 (NonexistUnit)`：军官 `unitID` 列表中所有单位类型均未出现在双方场上；
   - `2 (SupplyPercent)`：满足下节投资占比约束。
   未通过者被移除，从其类型组剩余通过条件的变体中均匀抽一名替换（仅剩一名时仍消耗一次随机）；无合格变体则不补位。遍历结束后统一追加替换项并重排。
2. **等级权重与抽牌**：`GetCurrentReinforceItemProbabilityData` 取回合号不超过当前回合的最后一行 `reinforceItemProbabilityDatas`（1–5 级整数权重），`GenLvProbs` 将无可用候选（须满足 `earliestRound` 及正 `latestRound`）的等级权重归零。
3. **`RoundRand`**：抽取 `Config.reinforceItemCount` 张卡。每张先按剩余等级权重均匀抽等级，再用 `RandOnce` 在该等级候选窗口内抽取并与当前起始位置交换（窗口仅剩 1 张时不消耗随机且不交换）；等级抽空即权重归零，抽完重排。
4. **4 级指挥官技能互斥**：只要发牌中**出现**任意 4 级指挥官技能（不论双方是否选取），下一数字回合排除全部 4 级指挥官技能（单位增援回合不会顺延该排除）。

## 投资占比条件（`SupplyPercent`）

单位改造类军官携带 `appearCondition = 2` 及参数 `[p0, p1]`（标准卡均为单单位 `[0, 15]`）。`CollectPlayerUnitEconomies` 为每位真实玩家统计回合开始时场上各单位价值：
- 该类型每支编队累加 `UnitUtility.CalculateUpgradeLevelCost`（购买价 + 每升一级价格；标准单位各等级升级价相同，即购买价 + `(n - 1) × 升级价`）；
- 累加该类型一次 `CardData.unlockPrice`；
- 累加该类型已激活科技的 `UnitTechnologyManager.CalculateUpgradeCost`。

`TotalValue > 0` 且 `p0 ≤ p1` 时，要求双方均满足 `TotalValue × p0 ≤ 100 × sum ≤ TotalValue × p1`（零投资仅在 `p0 ≤ 0` 时通过）；任一方不满足即淘汰。

## 单位增援

`GenerateUnitReinforceItems` 请求 `unit_reinforcement_quantity` 张 `activeRound` 等于当前回合的单位卡；已激活军官的 `preventUnitReinforcements` 列表全程排除对应单位，单次发牌不重复出现同一单位类型。

1. **`UnitFirstRand`**：额外排除双方场上已有单位，按卡 ID 排序后均匀抽取。计数初值为 `min(请求数, 候选数)`，**每次抽取递减一次且每移除一张同单位变体再递减一次**，因此即使仍有其他合格单位也可能提前结束。
2. **`UnitSecondRand`**：用另一套双边总投资分补足余位（每支场上编队计 `CardData.baseMoney` 不含等级、每个商店已解锁单位计 `unlockPrice`、组合表内单位累加双方已激活科技 `CalculateUpgradeTechnologyCost`，不计军官折扣）。按“投资分升序、卡 ID 升序”排列（未出现单位为 0），每槽从最低分候选中均匀抽一张并移除该单位所有变体（单候选仍消耗一次随机）。
3. **补给替换**：若当前回合达到或超过排期的 `supplyRound`，将最后一张发牌替换为 `supplyReinforceID[clamp(round - supplyRound)]`（被替换卡的随机抽取已发生）。

## 放弃发牌

每回合均可放弃发牌换取补给：普通回合发放地图的 `MatchSetting.giveUpSupply`；单位增援回合发放所选排期对应回合的 `UnitReinforceRoundPool.GetGiveUpSupply(round)`。不会被任何卡池发出的卡牌分类见 [reinforce_items.md](reinforce_items.md#不会进入卡池的卡牌)。

## 锚点

- 卡池归属、窗口与互斥：`ReinforceItemData.scope`、`ItemData.limitedScene`、`OfficerData.typeID`、`ReinforcementRandomObject_Common.RandomTypeGroup`、`UnitReinforceData`、`ReinforceItemData.earliestRound`、`ReinforceItemData.latestRound`、`ReinforceItemData.canRepeated`、`OfficerData.preventUnitReinforcements`
- 回合派发与卡池日志：`ReinforcementSystem.OnEnterDeployment`、`ReinforcementSystem.GenerateReinforceItems`、`ReinforcementRandomObject_Common.Generate`、`UnitReinforceRoundPool.RoundGroup`、`ReinforcementRandomObject_Common.GenerateUnitReinforceItems`、`ReinforcePool.OnNewRound`、`ReinforcePool.CheckReinforeCondition`、`ReinforcePool.SelectReinforce`、`ReinforcePool.m_ReinforceOperation`、`ReinforcePool.ApplayOperation`、`ReinforcementSystem.TakeRefinforcePoolSnapshot`、`ReinforcementSystem.ApplyRefinforcePoolSnapshot`
- 权重抽取与 4 级技能排除：`ReinforcementRandomObject_Common.GetCurrentReinforceItemProbabilityData`、`ReinforcePool.GenLvProbs`、`ReinforcePool.RoundRand`、`ReinforcePool.RandOnce`、`Config.reinforceItemCount`、`ReinforcePool.CheckAppear`
- 投资占比与单位增援两轮抽取：`ReinforcementRandomObject_Common.CollectPlayerUnitEconomies`、`PlayerUnitEconomy.TotalValue`、`UnitUtility.CalculateUpgradeLevelCost`、`OfficerData.appearConditionParameter`、`ReinforcementRandomObject_Common.UnitFirstRand`、`ReinforcementRandomObject_Common.UnitSecondRand`、`UnitTechnologyManager.CalculateUpgradeCost`、`UnitUtility.CalculateUpgradeTechnologyCost`
- 补给替换与放弃退款：`UnitReinforceRoundPool.supplyRound`、`UnitReinforceRoundPool.supplyReinforceID`、`MatchSetting.giveUpSupply`、`UnitReinforceRoundPool.GetGiveUpSupply`、`ReinforcementSystem.m_RoundGiveUpSupply`

## 未确立

- 回合快照采集的精确调用点及终局回合发牌后的随机流尚未核对。
- `CollectPlayerUnitEconomies` 遍历接口在 dump 中未具名，对已出售/阵亡编队的区分未经独立样本分离。
- `p0 > p1`（排除区间）、`supplyRound` 替换、最后一个单位增援回合放弃退款及非标准模式/负种子尚未在实测样本中触及。
