# 1v1 地图与中立水晶（1v1 Maps）

标准 1v1 布局通过 `map_id`（缺省取 `1021`）选择 `ConfigDataContainer.matchSettings` 行及其指向的 `MapData`（详见 [`catalogs/maps.json`](../../catalogs/README.md)）：

| MapID | 地图 | 变体 | MapData |
| ---: | --- | --- | --- |
| `1001` / `1031` / `1032` | Railway Town | 日 / 黄昏 / 深夜 | `map_1V1Desert_default`（含 73 颗 3 级优先水晶，均在蓝方半场） |
| `1011` / `1012` | Forest Eye | 普通 / 锦标赛（仅回合上限不同） | `map_1V1Grass`（全为 1 级优先水晶） |
| `1021` | Training Base | 普通模式 | `map_1V1MilitaryBase`（全为 1 级优先水晶） |

`1022` 为教学模式，标准 1v1 显式拒绝。共享同一 `MapData` 的地图（如 `1001`/`1031`/`1032`）战斗结果完全相同。

## 棋盘区域与地图边界

所有标准 1v1 地图共用 `map_layout_1V1_default`（每方 3 个部署区，均在第 2 回合开放，标准地图不启用 `newMapMode` 扩区）。蓝方坐标系（即世界坐标系）如下，红方为其旋转 180°：

| 区域 | `x` | `y` | 尺寸 | 朝向 |
| --- | --- | --- | --- | --- |
| 主部署区 | `-300..300` | `-310..-10` | `600 × 300` | 向前（`+y`） |
| 左侧翼 | `-360..-300` | `10..310` | `60 × 300` | 向右（`+x`） |
| 右侧翼 | `300..360` | `10..310` | `60 × 300` | 向左（`-x`） |

中线 20 m 带（`-10..10`）不属于任何部署区。**全图边界**为六个区域的无填充并集：`x ∈ [-360, 360]`、`y ∈ [-310, 310]`（`720 × 620 m`）；战场技能可用区为全图各边缩进其有效 `subEffectRange`（扩展区技能取全图，见 [battle_skill.md](battle_skill.md#几何范围与目标区域)）。落位规则见 [landing.md](landing.md)，编队朝向见 [unit-rules.md](../spec/simulation/unit-rules.md)。

## 地图中立水晶与避障

- 地图建筑除四座固定能量塔外，其余 `teamType = -1` 的条目为中立 `FightCrystal`，坐标经 `CrystalElement.GetPosition` 向下取整为整数米（`MapVector`）。
- **优先级 `>= 2` 进入 RVO 树**：以各自 `pathfindingColliderPriority` 奇数位层注册为不可移动代理（仅 `map_1V1Desert_default` 存在优先级 3 水晶，阻挡优先级 `<= 3` 的 Fang/Crawler/Mustang）；优先级 `1` 的水晶不进入 RVO 树但仍参与下方碾压与弹道检测。
- **入树顺序**：蓝塔 → 蓝建筑 → 红塔 → 红建筑 → 按地图表序的水晶 → 单位（直接影响 RVO 四叉树扩容分裂时机）。
- **被编队压住的水晶移除**：圆形严格侵入任一部署编队旋转足迹的水晶不进入战斗（仅切边保留）。

## 地面碾压与弹道摧毁水晶

- **地面单位碾压（`BuildingCollideController`）**：碰撞优先级严格高于建筑的存活地面单位（有效可见度至 `Disappear`，空中单位不可碾压）在边缘接触（`Distance2D <= 0`）时直接 `ReduceLife` 摧毁水晶。碰撞树仅在 `BattleSystem.Init` 预处理时建一次，不含后续放置的城墙；每个建筑维护基于最大速度与树深（最大深度 7）的下次检测倒计时。`BuildingSystem` 晚于 `DeadEffectSystem` 更新，因此被碾压的水晶会留在死亡队列中**将战斗终局多推迟一帧**。
- **弹道顺路摧毁（`BuildingDamageController`）**：弹道创建时沿路径缓存正强度的存活水晶并计算首次检测延迟；当弹道攻击强度**严格大于**水晶强度（技能正强度覆盖拥有者强度，导弹取 `Int32.MaxValue`）且命中时，移除候选并直接扣血而不中断弹道飞行。该路径早于 `DeadEffectSystem`，可在同帧出队。

## 锚点

- 地图区域与边界：`MapData.layoutName`、`MapLayout.playerTerritories`、`PlayerTerritory.mainRegionID`、`MapRegion.activeRound`、`Map.RefreshBound`、`PlayerTerritory.RefreshBound`、`MapRegion.MapRegion`、`PlayerController.GetRegionForCommanderSkill`、`CommanderSkillBase.IsEnableAreaExtend`、`MatchSetting.get_RegionSizeOffset`、`MapSystem.TryLoadNewMapData`、`MatchSetting.mapData`
- 水晶创建、取整与 RVO 注册：`MapData.buildingDatas`、`BuildingData.teamType`、`BuildingData.enablePathfinding`、`BuildingData.pathfindingColliderPriority`、`FightCrystal.FightCrystal`、`RVOControllerFixed.SetRadius`、`RVOControllerFixed.RefreshCollideInfo`、`CrystalElement.GetPosition`、`MapVector.MapVector`、`FightBuildingLoader.Load`、`FightController.CreateFightTower`、`FightController.CreateFightBuilding`
- 地面碾压与终局门禁：`BuildingCollideController.IsAvailableBuilding`、`BuildingCollideController.Update`、`BuildingCollideController.Check`、`BuildingCollideController.IsMechMoveIntoBuilding`、`BuildingFunctionController.Init`、`BuildingSystem.Preprocess`、`BuildingSystem.OnFightStart`、`BuildingSystem.AddBuilding`、`BattleSystem.Init`、`BuildingSystem.Update`、`FightController.AddModules`、`FightActor.ReduceLife`、`DeadEffectSystem.IsStepFinish`、`FightCrystal.OnDead`
- 弹道顺路摧毁：`BuildingDamageController.IsAvailableBuilding`、`ProjectileController.GenerateTargetBuildings`、`ProjectileController.IsHitBuilding`、`ProjectileController.OnHitBuilding`、`FightProjectile.Update`、`FightProjectile.GetAttackStrength`、`FightProjectileSkill.GameRiver.Fight.IProjectileDataSource.GetAttackStrength`、`FightLandMine.GameRiver.Fight.IProjectileDataSource.GetAttackStrength`、`ConstructionData.ConstructionData`、`ConstructionData.GetAttackStrenth`、`LineRange.Contains`、`FightUtility.IsLineCrossSphere`

## 未确立

- 优先级 1 水晶不入 RVO 树、编队压住水晶被剔除、以及双塔排在水晶之前入树的具体原生筛选方法尚未逐一定位（当前由实机对比确立）。
- 弹道被高强度水晶阻挡或范围溅射波及水晶的路径，以及贴地图边缘释放战场技能尚未有实机样本。
