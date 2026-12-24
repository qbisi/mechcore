# 单位经验（Unit Experience）

本规则说明单位各等级的满经验阈值、强化训练（Intensive Training）的填满语义，以及战斗内击杀产经验与军官/科技经验倍率的结算规则。各单位每级经验表位于 [`catalogs/units.json`](../../catalogs/README.md)（`units.*.experience`）。

## 满槽阈值与经验表公式

- **阈值读取**：`MechExpData.PreProcess` 将 `upgradeLv2..upgradeLv9` 组装为 `[0, upgradeLv2, …, upgradeLv9]`（按 `CardLevel` 索引，`Level1 = 0`）。所有读写方查询“当前等级 + 1”对应项，且 `MechExpData.GetData` 对越界索引钳制在末项，因此 **9 级与 8 级共享同一满槽阈值**（除非编队 `DataSet` 写入了 `UpgradeExp` 覆盖）。
- **满槽状态**：`MechTeam` 独立维护 `hasEnterMaxExp`（由 `IsExpMax` 返回），供三处读取：`ExpSystem.IsValidOwner`（满槽单位不再分摊战斗经验）、`CS_AddExp.CheckAvaliable`（强化训练拒绝满槽单位）以及升级判定。付费升级会将新等级经验重置为 0（见 [action.md](../spec/document/action.md#upgrade_unit)）。
- **经验表拟合规律**：除 Vulcan 外，所有标准单位满足 `upgrade_exp(unit, n) = round_half_up(base × F(n))`（`F(1..8) = 1, 2.25321, 3.5618, 4.49028, 5.21046, 5.79888, 6.29639, 6.72735`）；Vulcan 2–8 级以 `1.1 × base` 为基数。实际运行时一律直接查表。
- **强化训练（Intensive Training，`1100001`）**：部署期免费技能，将目标编队当前经验直接置为本级满槽值（不改变等级，拒绝 9 级或已满槽目标）。

## 战斗内击杀产经验

每支编队开战时经验初始化为哨兵值 `-1.0`（首次获得经验时从 `0` 起算）。单位阵亡按等级提供 `loot_exp`，能量塔提供 `100`，建筑提供其配置 `exp`。每次击杀的经验**发两份**：

1. **击杀者整份**：若击杀者为存活、非召唤、未被敌方控制且未满槽的单位，其编队获得整份经验；若非单位击杀（如炮台、导弹），该份并入下方共享池。
2. **等额共享池均分**：向所有满足“可获经验”条件且满足以下任一条件的编队每人分一份（同编队多成员只占一份，击杀者编队可同时领整份与一份共享）：
   - 战斗中曾对该目标造成 **至少 1 点实际伤害**（0 伤命中不计，如燃烧弹弹壳或首击倍率截断为 0 的 Steel Ball 光束）；
   - 击杀方在距目标 65 m（边到心）内有成员（先经阵营单位四叉树 65 m 方形粗筛再做圆判定——因四叉树按整节点返回，单位超过 20 台时 65 m 内成员也可能漏检；节点内尚未移出的阵亡成员同样可触发其编队入池）。
   - 若为非单位击杀且无人满足共享条件，则分给击杀方全部可获经验的编队；召唤物不占名额也不分经验。
3. **无归属、友军误伤与自爆**：
   - 空投砸落伤害无归属，无论哪方释放，其击杀（含空投自身被砸死）均归被杀者的**敌方**；
   - 同阵营友军误伤（如友方爆炸击杀）将共享池分给被杀者的敌方 65 m 内编队及曾命中它的编队；
   - `SuicideEffect` 自杀不产出任何经验。

## 军官与科技的经验倍率

- **军官倍率**：写入单位卡牌 `UnitDataChangeFloatRate.ExpChangeRate`（正向累加、负向连乘），作用于该编队的整份与共享经验，不改变满槽阈值。
- **科技倍率**：写入单位自身 `MechDataChangeFloatRate.ExpChangeRate`（科技被禁用时不生效）；击杀整份取击杀者倍率，共享池取编队首台单位倍率。
- **组合与封顶**：单次增益按 `amount × (1 + card_add + unit_add) × card_reduce × unit_reduce` 计算，由 `FPoint.Min` 封顶至满槽值（距满槽不足 43 raw 时直接拉满；满槽编队仍占附近名额但不实际入账）。战斗结束时 `MechTeam.PruneExp` 将小数经验截断为整数带入下一回合。

## 锚点

- 满槽表与状态标志：`MechExpData.PreProcess`、`MechExpData.GetUpgradeExp`、`MechExpData.upgradeLv2`、`UnitSystem.ChangeLevel`、`UnitUtility.GetUpgradeExp`、`CardData.GetUpgradeExp`、`CardElement.GetNextLevelExp`、`MechTeam.hasEnterMaxExp`、`MechTeam.IsExpMax`、`CardElement.IsExpMax`、`ExpSystem.IsValidOwner`、`CS_AddExp.CheckAvaliable`
- 击杀经验分配与四叉树范围：`ExpSystem.OnActorHitted`、`ExpSystem.DoCalculateExp`、`ExpSystem.AddAttackData`、`ExpSystem.AddRangeUnit`、`Config.assistKillExpRate`、`Config.assistExpRange`、`RectRange.Overlaps`、`FightTeam.CreateQuadtree`、`GroupManager.GetOpponentGroups`、`SupportUnitCreator.PerformAirDropDamage`、`FightCalculator.CalculateHitActorDamage`、`FightCalculator.PerformHitTargetEffect`、`DamagePerformer.PerformHitTargetEffect`、`SuicideEffect.Perform`
- 经验产出、倍率组合与战后截断：`MechExpData.lootExpLv1`、`FightMech.GetProvideExp`、`FightCrystal.GetProvideExp`、`towerDefaultDatas.exp`、`MechTeam.AddExp`、`MechTeam.ChangeExpRate`、`MechTeam.PruneExp`、`MechTeam.MechTeam`、`MechTeam.meches`、`CardElement.RefreshExpRate`、`UnitDataChangeFloatRate.ExpChangeRate`、`MechDataChangeFloatRate.ExpChangeRate`、`TechnologyData.GetExpChangeRate`、`FightMech.GetDataFloatAddRate`、`FightMech.GetDataFloatReduceRate`、`OfficerData.get_ExpChangeRate`、`OfficerData.GetExpChangeRate`、`MechDataModifer.TryAddCommonData`、`BattleSystem.OnFightOver`、`FPoint.Min`

## 未确立

- 伤害被个人能量护盾完全吸收（扣血为 0）时是否被 `ExpSystem.OnActorHitted` 忽略尚未有实机样本区分。
- 强化训练对 5–8 级及满级/满槽拒绝的实机夹具，以及战后满槽经验转等级的具体触发点尚未闭环。
- `UpgradeExp` 覆盖写入源，以及多条/负向经验倍率在同一卡牌上的组合尚无实机样本。
