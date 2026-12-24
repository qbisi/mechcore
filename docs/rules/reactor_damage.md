# 核心掉血结算（Reactor Damage）

本规则覆盖标准 1v1 降核心模式（非异步、非其他计分模式）在战斗结束后对双方反应堆核心造成的伤害。各单位分等级基础分见 `catalogs/units.json`（`units.*.reactor_score` 与 `extra_reactor_scores`），三项折算倍率见 `constants.reactor_score_rates`。

## 单单位计分

战斗结束时仍存活且位于某阵营 `activeMeches` 中的单位为当前效忠阵营计分；已阵亡单位不计分。单单位分值为其等级基础分乘以全部适用倍率后**一次性向下取整**：

```text
score(unit) = floor(score_at_level(unit) × Π 适用倍率)
```

- **召唤单位（`support`）**：非本方编队部署产生的一切单位（技能召唤、战中生产线/亡语召唤、军官或科技在建局时附加的单位；原生判定为 `mechCreateType` 非默认部署类型）。
- **复活单位（`rebirth`）**：本场战斗中曾阵亡并经复活科技拉起的单位（`rebirthCount > 0`；复活不新建实体，保留原单位）。
- **叛变单位（`team_changed`）**：战斗结束时效忠于非初始阵营的单位，为当前控制方计分。

多项倍率可叠加连乘（如召唤单位同时被控制或复活），超出等级表的等级按表末行取值。

## 阵营总分与核心扣血

一方总分为其存活单位分值之和；每个总分大于 0 的阵营直接从对方核心扣除同等数值，无上下限钳制、无回合加成、不计摧毁的能量塔数量（战中拾取补给箱会先计入报告再扣除，不影响核心掉血）：

- **仅一方存活**：仅败方扣血；
- **双方均存活**（如超时）：双方互扣对方总分；
- **双方全灭**：均不扣血。

## 锚点

- 战斗结束计分与扣血链路：`BattleSystem.OnFightOver`、`FightResultController.CalculateResult`、`FightResultController.CalculateScore`、`FightOverStateController.Enter`、`TeamSystem.CalculateFightScore`、`TeamScoreCalculator.Perform`、`TeamScoreCalculator.CalculateTeamScore`、`TeamScoreCalculatorReduce.Perform`、`TeamScoreGaugeReduce.ChangeScore`、`FightTeam.activeMeches`、`FightReport.Score`、`FightReport.DestroyedCrystalCount`、`FightRecord.Bonus`、`Player.reactorCore`、`Player.reactorCoreReduceValue`、`BattleSetting.ScoreMode`、`Match.IsAsyncMode`
- 单单位分值与三项倍率：`FightMech.GetScore`、`FightMech.mechCreateType`、`FightMech.rebirthCount`、`FightMech.AddRebirthCount`、`MechExpData.GetScore`、`MechExpData.scoreLv1`、`MechExpData.GetData`、`Config.supportUnitScoreRate`、`Config.rebirthUnitScoreRate`、`Config.teamChangedUnitScoreRate`、`RebirthTech.GetRebirthCount`、`RebirthTech.GetUnitID`、`DeadRebirthController.PerformDeadEffect`、`RebirthTask.RebirthMech`

## 未确立

- 召唤单位等级在文档中未单独记录（当前表中召唤单位各等级分值相同，若未来出现随等级变化的行则需补充定义）。
- 模拟器当前以“战中产生而非编队部署”近似原生 `mechCreateType` 判定，尚无区分二者的专项样本。
