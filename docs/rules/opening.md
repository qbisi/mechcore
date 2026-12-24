# 种子开局初始化（Seeded Opening Initialization）

本规则覆盖标准 1v1 无特殊规则下的开局初始化（地图 `1001`、`1011`、`1021`、`1031`、`1032`）：随机流拆分、增援预初始化、开局防御建筑排布、选项数量与多样性下限。后续发牌见 [reinforcements.md](reinforcements.md)，配置表位于 [`catalogs/`](../../catalogs/README.md)（`opening`）。

## 双随机流与 `GRRandom`

- `Match.random` 作为开局与增援随机流，由 `BattleInfo.SystemSeed` 初始化。
- `MapSystem.Init` 以相同的 `Match.random.seed` 创建独立地图随机流，不消耗对局随机流；因此建筑布局抽取不影响开局与增援发牌。
- `GRRandom` 底层委托 Lua `RanState`（xoshiro256**，种子 `[seed, 0xff, 0, 0]` 后丢弃 16 次预热值，区间映射采用掩码拒绝采样）；`GRRandom.ServerRand(bottom, top)` 返回 `math_random(bottom + 1, top) - 1`。

## 开局前的增援初始化

`ReinforcementSystem.Init` 创建增援对象并按固定顺序初始化（`limitedScene` 为空或含标准场景 `1`）：

1. **`RandomTypeGroup`（开局专家，`scope = 2`）**：标准开局专家 `typeID` 均为 `0`，不触发抽样。
2. **`RandomTypeGroup`（普通军官，`scope = 1`）**：按正 `typeID` 升序遍历类型组、组内按军官 ID 升序；单成员组直接保留，多成员组调用一次 `ServerRand(0, member_count)` 保留一名代表。`typeID = 0` 不参与。
3. **`InitUnitReinforce`**：按场景过滤 `unitReinforceRoundPool` 并按 ID 排序，调用一次 `ServerRand(0, count)` 选定本局单位增援排期。

完成后随机流停在 Round 0 起始态，随后 `BattleOpeningController` 依次为蓝方、红方发开局选项。

## 防御建筑布局与地图预设

- `MapSystem.LoadConstructionLayout` 用地图随机流调用 `RandomElementSync` 从地图的 `MatchSetting.constructionGroupID` 中选定一组建筑布局（标准组均允许水平翻转且 `isOnlyMirrorSymmetry = false`、`isCompact = false`）。
- 随后地图随机流按蓝先红后各调用一次 `GRRandom.NextBool`（等价于 `Next(1000) < 500`，含拒绝采样），为真时翻转该方局部 `x` 坐标。
- `MapRegion.ConvertToWorldPoint` 将组内各建筑局部坐标按主部署区朝向旋转后加上主区中心（蓝朝向 `0`、红朝向 `2`，红方在文档旋转半圈后双方中心一致，文档坐标为整数 `(±local_x, local_y + center_y)`）。
- 初始核心血量由 `MatchSetting.GetReactorCore` 按席位索引从 `reactorCores` 读取（长度不足 2 时全员取首项）；回合上限 `maxRound` 经 `BattleSetting.Refresh` 传入，由 `GSCI_Round.IsOver` 在达到上限时判 `MaxRoundLimit`（如普通 Forest Eye `1011` 为 40 回合，锦标赛版 `1012` 为 13 回合）。开局前双方无默认商店单位与指挥官技能。

## 选项数量与多样性比较

- **选项数**：`BattleOpeningController.CalculateChooseCount` 取 `Config.advanceTeamSetting.chooseCount` 与“各池容量除以共享玩家数”的最小值（标准池足够大，恒等于 `chooseCount`）。
- **多样性下限**：`BattleOpeningController.PrepareData` 将地图的 `advanceSameUnitMaximum` 传入 `ReinforcementSystem.RandAdvance` 作为 `diffUnitLimit`——尽管名字含 `Maximum`，实际作用是**不同单位种类的下限**。对候选触及的每个价位档，将“已有不同种类数 + 本候选新增种类数 + 本次之后的剩余选取数（`num - taken - 1`）”求和，低于 `diffUnitLimit` 即拒绝。

## 锚点

- 双随机流与范围抽取：`MapSystem.Init`、`GRRandom.ServerRand`、`GRRandom.NextBool`
- 增援初始化顺序：`ReinforcementSystem.Init`、`ReinforcementRandomObject_Normal.Init`、`ReinforcementRandomObject_Common.RandomTypeGroup`、`ReinforcementRandomObject_Common.InitUnitReinforce`
- 建筑布局、核心血量与回合上限：`MapSystem.LoadConstructionLayout`、`MapSystem.LoadConstruction`、`MapRegion.ConvertToWorldPoint`、`MatchSetting.GetReactorCore`、`BattleSetting.Refresh`、`GameplayController.GetMaxRound`、`GSCI_Round.IsOver`、`ConfigDataContainer.matchSettings.maxRound`
- 开局选项数与多样性下限：`BattleOpeningController.CalculateChooseCount`、`BattleOpeningController.PrepareData`、`ReinforcementSystem.RandAdvance`

## 未确立

- 修改后的自定义卡池、非标准模式及负的对局种子不在覆盖范围内。
