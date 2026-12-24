# 行动合法性（Action Legality）

部署阶段的每项玩家决策（[action.md](../spec/document/action.md)）在执行前都会返回 `PlayerActionCheckResult`，非 `OK` 一律拒绝且不改变局势。本规则覆盖标准 1v1 对局，各条件按原生校验顺序排列（顺序只决定拒绝原因码，不决定是否拒绝）；具体价格、槽位数与次数上限见对应目录与相邻规则。

## 两层校验

所有行动先经过 `PAP_<Action>.Check`；若执行器通过发出对局行动落地，还会再经过 `MAP_<Action>.Check`（`use_equipment`、`move_unit`、`upgrade_unit`、`release_contraption`、`active_energy_tower_skill` 均走双层）。两层皆为 `OK` 才合法；所有行动仅限回合部署阶段。`buy_unit` 先在主部署区落位再移动至目标坐标，因此同时受购买与移动两套条件约束。

## 逐行动条件

- **`choose_advance_team`**：本方尚未选择开局（`RepeatAction`）；`index` 属于本方开局选项且队伍在候选中（`InvalidItem`，已选则 `RepeatAction`）；若选项携带增援卡，须在本方增援选择完成前（`RepeatAction`）。
- **`choose_reinforce_item`**：选项属于本方当前发牌（`UnknownItem`）；非放弃项须补给足够（`NotEnoughSupply`）且位于当前增援步候选中（`InvalidItem`）；本方仍有剩余增援步（每步仅选一次，否则 `RepeatAction`）。标准 1v1 自第 2 回合起每回合发牌且首项决策必须作答（除非投降）；关闭增援的模式（如训练场）不发牌。
- **`buy_unit`**：主部署区有空位放下该单位足迹（`InvalidPosition`）；商店已解锁该单位（`InvalidUnit`）；若启用同单位上限则当前数量未满（`UnitCountLimit`，标准 1v1 无此上限）；补给足够（`NotEnoughSupply`）；满足回合购买次数上限（`NotEnoughCount`，标准 1v1 不启用单单位限购）；落位后移至目标坐标需满足 `move_unit`。
- **`unlock_unit`**：商店允许解锁（`InvalidAction`，仅生存模式关闭）；单位当前仍锁定（已解锁报 `InvalidUnit`）；补给足够（`NotEnoughSupply`）且本回合有剩余解锁次数（`NotEnoughCount`）。
- **`upgrade_unit`**：本方持有该编队（`InvalidUnit`）；两层均未达满级（`LevelMax`）；补给足够（`NotEnoughSupply`）；经验条已满（`NotEnoughExp`，新购与刚升级均归零，Intensive Training 可在战前填满）。
- **`upgrade_technology`**：`tech` 属于本方开局 loadout 为该单位准备的科技集合（`InvalidItem` / `UnknownItem`）；尚未研发（`InvalidAction`）；补给足够（`NotEnoughSupply`）；若存在前置科技则已研发（`UnknownTarget` / `InvalidTarget`，标准 1v1 无前置科技）。**不检查该单位是否在商店已解锁。**
- **`active_blueprint`**：属于本方可激活蓝图（`InvalidItem`）、尚未激活（`RepeatAction`）且等级不超 `BlueprintManager.currentMaxLevel`（`LevelMax`；地图提供各链 1 级，激活 1 级后替换为 2 级，研究中心蓝图仅在启用蓝图研究规则时开放）；已达解锁回合（`RoundLimit`）；需研究回合数的蓝图有空闲研究槽（`Researching`）；补给足够（`NotEnoughSupply`，含每已激活蓝图的递增价，标准 1v1 增量为 0）。
- **`active_energy_tower_skill`**：属于本方技能（`InvalidItem`）且本回合未激活（`RepeatAction`）；补给须在生效前即覆盖全价（`NotEnoughSupply`）；本回合购买上限加上技能修正不为负（`NotEnoughCount`）。
- **`strengthen_tower`**：属于本方能量塔且开放强化选项（`InvalidTarget`，标准 1v1 双塔均开放）；存在下一等级（`LevelMax`）；补给足够（`NotEnoughSupply`）。
- **`use_equipment`**：装备在库存中（`InvalidItem`）且无人佩戴（`EquipmentLimit`）；本方持有目标编队（`InvalidUnit` / `UnknownTarget`）；单位可佩戴且有空槽（`TargetLimit`，见 [equipment.md](equipment.md)）；满足装备目标限制（`InvalidTarget`）。
- **`move_unit`**：本方持有该编队（`InvalidUnit`）；目标坐标落在本方某部署区（`InvalidPosition`）且该区本回合已开放（`RoundLimit`，侧翼第 2 回合开放）；编队本回合可移动（`IsMoved`，见 [mobility.md](mobility.md)）；足迹完全落入区域且不与已有物体重叠（`RegionLimit`），同批多编队移动彼此不重叠（`InvalidAction`）。
- **`release_commander_skill`**：指向单位或建筑时，技能不得处于激活（`RepeatAction`）或冷却中（`Cooling`，见 [commander_skills.md](commander_skills.md)），目标须归属本方（`UnknownTarget`）且符合技能限制（`InvalidTarget`）；指向区域时仅检落点（见 [battle_skill.md](battle_skill.md)），不检槽位冷却。
- **`release_contraption`**：属于本方持有的装置（`InvalidItem`，开局即获全部装置）；补给足够（`NotEnoughSupply`）且本回合仍有剩余释放次数（`NotEnoughCount`）；坐标位于该装置可用区内（`InvalidPosition`：拦截装置与地雷取完整主部署区，其余装置四周向内缩进各自边距，拦截装置还按移动规则校验足迹）。
- **`concede` / 结束部署（`finish`）**：不校验任何前置条件。

## 锚点

- 双层校验与结果枚举：`PlayerActionCheckResult`、`PAP_BuyUnit.Check`、`PAP_FinishDeploy.Check`、`MAP_UseEquipment.Check`、`MAP_MoveUnit.Check`、`MAP_UpgradeUnit.Check`、`MAP_ReleaseContraption.Check`、`MAP_ActiveEnergyTowerSkill.Check`
- 开局与增援：`PAP_ChooseAdvanceTeam.Check`、`BattleOpeningController.IsSelected`、`BattleOpeningController.GetOpeningData`、`PlayerController.CanSelectAdvanceTeam`、`AdvanceTeamSystem.GetAdvanceteamTeam`、`ReinforcementManager.IsChooseFinished`、`ReinforcementSystem.IsReinforcementEnabled`、`PAP_ChooseReinforceItem.Check`、`ReinforcementManager.CanChooseReinforceItem`、`ReinforcementManager.GetItem`、`ReinforcementManager.roundReinforceItems`、`ReinforcementManager.reinforceProgress`、`ReinforcementManager.choosedReinforceItems`、`AddSupplyReinforceItem`
- 商店购买与解锁：`ShopManager.CanBuyUnit`、`TerritoryManager.CanAddUnit`、`TerritoryManager.GetAvailiblePositionForNewActor`、`ShopDataChangeInt.SameUnitCount`、`UnitManager.GetUnitCount`、`ShopManager.hasBuyCountLimit`、`Shop.buyCount`、`Shop.unitCounts`、`ShopManager.CanUnlockUnit`、`ShopManager.canUnlockUnit`、`Shop.GetLockedUnit`、`Shop.UnlockCount`、`SystemOfficerController.ChangeSameUnitCount`、`OfficerData.sameUnitCount`、`ShopManager.SetBuyCountPerUnit`、`ShopManager.AddBuyCountLimit`、`SurviveGameplayController.OnMatchStart`、`ShopManager.DisableUnlockUnit`
- 升级与科技：`PAP_UpgradeUnit.Check`、`UnitManager.CanUpgradeUnit`、`MechTeam.IsMaxLevel`、`CardElement.GetUpgradeSupply`、`MechTeam.expFloat`、`CardElement.GetNextLevelExp`、`CardElement.GetLevel`、`ExternalConfig.il2cppTest`、`PAP_UpgradeTechnology.Check`、`TechnologyManager.GetTechnology`、`TechnologyManager.IsOwner`、`TechnologyManager.technologyManagers`、`TechnologyManager.PrepareTechnology`、`UnitTechnologyManager.GetUpgradeCost`、`TechnologyData.previousTechID`
- 蓝图、塔技能与强塔：`BlueprintManager.CanActive`、`Blueprint.GetLevel`、`BlueprintManager.currentMaxLevel`、`BlueprintData.unlockRound`、`BlueprintData.researchTime`、`BlueprintManager.researchSlotCount`、`BlueprintManager.GetActivedCount`、`BattleInfo.BlueprintIncreaseSupply`、`BlueprintManager.PrepareBlueprint`、`MatchSetting.blueprints`、`BlueprintData.IsFirstLevel`、`GameRuleManager.IsEnableBlueprintResearch`、`BlueprintManager.Active`、`BlueprintManager.ReplaceBlueprint`、`EnergyTowerManager.CanActiveSkill`、`ActivableItem.isActive`、`EnergyTowerSkillData.supply`、`EnergyTowerSkillData.shopBuyCountChangeValue`、`ShopManager.GetMaxBuyCount`、`PAP_StrengthenTower.Check`、`BuildingManager.CanStrengthenTower`、`BuildingManager.hasStrengthenOption`、`BuildingManager.GetTowerStrengthenData`、`MatchUtility.GetMinLevelTowerStrengthenData`、`GuiderGameController.SetGuiderConfig`、`PlayerSnapshotController.ApplyTowerSnapshot`、`BuildingManager.ChangeHasStrengthenOption`
- 装备、移动、技能与装置：`EquipmentManager.CanUseEquipment`、`Equipment.owner`、`CardElement.CanAddEquipment`、`CardData.canAddEquipment`、`UnitDataChangeInt.EquipmentSlotCount`、`UnitManager.HasUnit`、`UnitUtility.IsEffectTarget`、`TerritoryManager.CanMoveUnits`、`PlayerTerritory.GetRegionForPosition`、`MapRegion.activeRound`、`CardElement.CanMovable`、`TerritoryManager.CanMoveUnitToPosition`、`MapRect.Overlaps`、`PAP_ReleaseCommanderSkill.Check`、`CommanderSkillManager.CanReleaseCommanderSkill`、`CommanderSkillBase.IsActive`、`CommanderSkillBase.coolingRound`、`IUnitEffectCommanderSkill.CheckAvaliable`、`ContraptionManager.CanRelease`、`ContraptionManager.IsReadyToRelease`、`ContraptionManager.contraptions`、`ContraptionManager.RemainCount`、`ContraptionManager.GetAvailableRegion`、`ContraptionManager.Init`、`Config.GetContraptionDatas`、`LandMineContraption`、`InterceptContraption`
