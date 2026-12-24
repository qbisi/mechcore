# 单位等级（Unit Levels）

已部署单位的等级（1–9）对应 `ConfigDataContainer.attributeUpgradeDatas` 的一行。其 `lifeRating` 与 `damageRating` 直接乘在单位基线血量与伤害上，**早于且独立于**任何军官/科技/装备/增益的 `DataSet` 叠加层。

## 规则

- **线性倍率**：在当前构建中，1–9 级每一行的 `lifeRating` 与 `damageRating` 均恰好等于等级 `n`，即 `n` 级单位的基础血量与基础伤害为 1 级的 `n` 倍；超出 `1..=9` 的等级无配置行，布局一律拒绝。
- **求值位置**：`FightMech.GetBaseLife` 与 `GetBaseDamage` 将 `IMechData` 基线与 `IMechLevelData` 倍率在 Q32.32 下相乘（血量转回整数，伤害以 Q32.32 交给 `DamageProperty.RefreshBaseDamage`）。随后 `DamageProperty.CalculateBaseDamage` 乘技能倍率并加技能固定值后再截断，`CalculateDamage` 最后应用动态技能与增益比率。因此军官/科技的百分比修正作用于**等级乘算后的基值**之上，而非与等级相加。
- **不影响其他属性**：等级倍率不作用于射程、移速或攻击间隔。

## 锚点

- 等级基值乘算与配置行：`FightMech.GetBaseLife`、`FightMech.GetBaseDamage`、`AttributeUpgradeData.lifeRating`、`AttributeUpgradeData.damageRating`
- 伤害属性接力链路：`DamageProperty.RefreshBaseDamage`、`DamageProperty.CalculateBaseDamage`、`DamageProperty.CalculateDamage`

## 未确立

- 建筑与能量塔不存在此套机甲等级倍率；9 级以上无配置行。
- `DamageProperty.CalculateBaseDamage` 读取的 `SkillDataChangeInt.AttackValue` 未发现写入源，也无相关实机样本。
