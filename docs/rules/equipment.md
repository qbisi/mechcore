# 装备（Equipment）

装备对应 `level0` 中 `EquipmentGroupData` 的配置行（普通属性修正位于 `equipmentDatas`，增益/吸血/护盾/生产线等专项效果位于各自子表）。装备 ID 即增援卡 ID，选取卡牌即入库存（卡牌体系见 [reinforce_items.md](reinforce_items.md)，名称与中英对照见 [docs/terminology/equipment.md](../terminology/equipment.md)，战斗内效果见 [equipment_effects.md](equipment_effects.md)）。

## 佩戴与多槽叠加

- **单位准入**：仅 `CardData.canAddEquipment` 为真的单位可佩戴装备（War Factory、Abyss、Mountain 不可佩戴）。`CanUseEquipment` 依次校验库存未占用、单位归属、可佩戴标志、空余装备槽与装备自身目标限制（`mechType`、`unitID`）。
- **装备槽数**：编队槽位数为 `1 + UnitDataChangeInt.EquipmentSlotCount`。标准对局中仅 Equipment Expansion（`10540`，`equipmentCountChangeValue = 1`）将槽位提至 2；双装备在布局与状态中按佩戴顺序记入 `equipments`，各自在独立通道生效。
- **允许佩戴两件同名装备并全额叠加**：`CanUseEquipment` 不与已佩戴列表去重；两件装备作为独立修正写入编队 `DataSet`（编队整型容器中除 `Level` 取最大外其余全部求和）。
- **升级价格减免**：`CardElement.GetUpgradeSupply` 将基础升级价乘以 `UpGradeSupplyRate` 后加上全部军官与装备的 `UpGradeSupplyChangeValue` 总和，再一次性下限截断至 0（例如两件 Enhancement Module 合计 `-200` 可使 200 补给的升级免费，但绝不倒找补给）。

## 锚点

- 准入与佩戴校验：`CardData.canAddEquipment`、`EquipmentManager.CanUseEquipment`、`CardElement.CanAddEquipment`
- 槽位列表与扩展：`CardElement.equipments`、`CardElement.GetEquipmentSlotCount`、`OfficerData.equipmentCountChangeValue`
- 编队整型汇总与升级计价：`CardElement.CardElement`、`DataIntGroup.Refresh`、`DataIntSingleMax.Refresh`、`UnitDataChangeInt.Level`、`CardElement.GetUpgradeSupply`、`UnitDataChangeInt.UpGradeSupplyChangeValue`、`UnitDataChangeInt.UpGradeSupplyRate`

## 未确立

- 单编队同时佩戴两件同名装备（含双 Enhancement Module 叠价）以及副槽佩戴非普通属性类装备（生产线/护盾/Buff）均已从代码读出，但尚无真机录制样本。
