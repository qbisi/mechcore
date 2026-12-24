# 单位与科技归属与定价（Units and Technologies）

每个单位对应 `ConfigDataContainer.cardDatas` 的一行及其 `mechID` 指向的 `mechDatas` 行；其可研发科技为该卡牌 `technologies` 字段列出的 ID 列表（分别落在 `level0` `TechnologyGroupData` 的对应子表）。完整实体名称与中英对照见 [docs/terminology/units.md](../terminology/units.md) 与 [docs/terminology/technologies.md](../terminology/technologies.md)，战斗内科技效果见 [technology_effects.md](technology_effects.md)。

## 归属与命名

- 布局与状态文档以官方英文名的蛇形拼写标识单位及科技。
- 科技的归属**严格以卡牌 `technologies` 列表为准**，不可凭 ID 末位数字猜测（例如 `1106` 属于 Melting Point、`503101` 属于 Vortex）。
- `CardData.defaultTechnologies` 属于新账号默认免费解锁配置，不参与对局逻辑。

## 研发计价

[`catalogs/technologies.json`](../../catalogs/README.md) 记录每项科技的基础 `supply`，`units.*.price` 记录单位购买、解锁与升级价。对局中实际研发费用由 `UnitUtility.CalculateUpgradeTechnologyCost` 计算：

```text
cost = base_supply + 已激活科技数 × step + tech.PlayerDataChangeInt.Supply
```

其中步进 `step` 优先取单位自身的正值 `techUpgradeIncreaseSupplyPerCount`，否则取全局 `Config.upgradeTechnologyCostIncreaseDelta`（目录 `constants.economy`）；若 `techUpgradeMaxSupplyLimit > 0` 则受其封顶。标准军官不写入 `PlayerDataChangeInt.Supply`。

## 锚点

- 单位卡牌与科技归属：`CardData.mechID`、`CardData.technologies`
- 科技研发阶梯计价：`UnitUtility.CalculateUpgradeTechnologyCost`、`CardData.techUpgradeIncreaseSupplyPerCount`、`CardData.techUpgradeMaxSupplyLimit`、`Config.upgradeTechnologyCostIncreaseDelta`

## 未确立

- 未追踪对局外代码对 `CardData.defaultTechnologies` 的消费点；科技研发计价公式已从构建读出，尚无专项实机价格夹具。
