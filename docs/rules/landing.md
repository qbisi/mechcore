# 单位落位与摆放（Landing）

本规则定义无玩家指定坐标的新编队自动落位（购买、增援发牌小队、开局部队、军官发放），以及手动移动与装置摆放的合法区域判定（服务于 [action.md](../spec/document/action.md) 与 [match.md](../spec/document/match.md)）。

## 自动落位规则

新单位默认落在己方主部署区（在世界坐标系下计算，红方区域为蓝方旋转半圈）：

1. **首选位置**：取主部署区中心（见 `catalogs/opening`），将编队最小角对齐 10 m 网格——即 `(中心 - 半足迹) / 10` 后按**奇进偶舍（round half to even）**取整再乘 10。因此宽度为奇数倍 10 m 的足迹会偏移 5 m（世界 `x = 5`，对应蓝方局部 `5`、红方局部 `-5`）。
2. **冲突搜索**：首选位置空闲则直接落位；否则按世界 `x` 升序为外循环、世界 `y` 升序为内循环遍历全部 10 m 网格点，取距首选位置严格最近的合法空位（等距时先遍历到的点胜出）。

**空闲定义**：旋转后足迹完全落入区域内，且与该区已有单位、建筑、非护盾/非导弹装置及己方两座能量塔（以 `MapData` 半径为半宽的正方形）均无正面积重叠（边线相接不重叠）。同批发放的多支小队逐一落位，后者避让前者。

## 移动与装置摆放

- 移动要求目标坐标所在部署区（主区或两侧翼；侧翼朝向不同，旋转交换宽深方向随之改变）完全容纳旋转后的足迹，且不与该区内除本次同批移动单位外的任何物体重叠，否则拒报 `RegionLimit`。
- 移动仅校验目标部署区，可跨任意两区直达；单次批量移动中的多个编队互不阻挡，允许直接互换位置。
- 装置（Contraption）摆放遵循同样的区域与重叠检验（护盾与导弹不占碰撞足迹）。

## 锚点

- 自动落位与网格奇进偶舍对齐：`TerritoryManager.GetAvailiblePositionForNewActor`、`PlayerTerritory.GetStartPosition`、`MapUtility.AlignToGrid`、`MapUtility.WorldToGrid`、`FPoint.RoundToInt`、`FPoint.Round`
- 最近空位搜索与严格重叠判定：`MapRegion.GetAvailiblePositionForElement`、`MapRegion.IsAvailible`、`MapRect.Overlaps`
- 移动与装置摆放校验：`PAP_MoveUnit.Check`、`TerritoryManager.CanMoveUnits`、`TerritoryManager.CanMoveUnitToPosition`、`MapUtility.IsAlignToGrid`、`ContraptionManager.CanRelease`

## 未确立

- 主部署区完全塞满无任何空位时的回退行为未经录制验证。
- 侧翼矩形边界与开放回合直接存于地图资产中，当前由仓库记录并在已有回放中无越界样本。
- `MapRegion.IsAvailible` 额外检查的“网格单元激活状态”未追查哪些部署操作会令格子失活。
