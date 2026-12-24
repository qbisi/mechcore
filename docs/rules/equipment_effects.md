# 装备战斗效果（Equipment Effects）

装备在佩戴编队上通过与军官相同的叠加层通道生效（单位级佩戴与多槽规则见 [equipment.md](equipment.md)，完整数据位于 `catalogs/equipments.json`）。标准 1v1 装备 `durability = -1`，跨回合永久保留（仅实验装备规则 `999903` 场景 `1300` 携带正 `roundDuration`，标准 1v1 拒绝）。

## 普通修正、条件激活与关联军官

- **属性写入**：`Equipment.AddData` 调用 `MechDataModifer.TryAddCommonData` 与 `SkillDataModifier.AddData`，按与[军官修正](officer_effects.md#修正组合规则)相同的公式组合并仅作用于佩戴编队；目标筛选遵循 [UnitUtility.IsEffectTarget](officer_effects.md#作用单位筛选)（多类型取交集，如 Barrier 要求 `Huge + Ground`）。所有装备子类（含 Absorption Module、Deployment Module 等）均先执行基类普通数值修正。
- **条件激活**：`Equipment.CheckCondition` 门控 `AddData`；如 Vanguard Module（`LessOrEqualUnitCount`）仅当己方部署的同种单位编队数 `<= 1` 时生效。
- **关联军官（`relatedTDOfficerID`）**：如 Dominator Module 触发 `TDOfficerEffect_MechParameterByEquipment`，提升佩戴者血量与伤害的同时，对己方所有**未佩戴** `excludeEquipmentIDs`（Dominator Module 自身）的友军施加 `-10%` 血量与伤害（多佩戴者彼此豁免并对非佩戴友军连乘减益）。关联军官把伤害减益直接写入主技能，独立编组的额外光束不继承这项减益；命中伤害与快照伤害均按各自技能计算。

## 增益与免疫装备

- **开战触发增益（Photon Coating）**：`BuffSystem` 早于 `CommanderSkillSystem` 运行；首帧为佩戴编队每台单位施加 `buffDatas 4000`（来源为自身），降低受击伤害并赋予无敌态（无敌免疫所有 `IsDebuff` 减益如 EMP，但**不免疫**非 debuff 的倒塔减益）。行军单位在抵达时启动开战 Buff（行军途中被控制者因无编队效果管理器回退至类型管理器而不启动装备 Buff）；复活时重置延迟重新触发。装备 Buff 不受 EMP 禁科技关闭（除非同单位携带科技 Buff 源一并停用控制器）。
- **免疫装备（Anti-Interference Module / Nullifier Armor）**：作为永久效果自开战即写入 `BuffManager.AddIgnoredBuff`（忽略组内 Buff 既不生效也不录制）且不受 EMP 关闭；Nullifier Armor 额外加成血攻、忽略更宽减益组（含烟雾/沙雾）、免疫 `SpeedChangeRate` 减速并免疫控制光束。

## 对空与再生护盾装备

- **Anti-Air Radar（`AirAttackEquipment`）**：作用于 `Ranged` 单位，设 `isInverseAirAttack` 与 `isKeepAirAttack` 为真——令原本不能对空的远程单位获得对空（`AirAttackValue +1`），同时保留已有对空能力；属装备源，不受 EMP 关闭。
- **Regeneration Barrier（`CompositeEquipment`）**：复合随身护盾（`Huge + Ground`）与 `recoverTime` 强化。护盾有能量时每帧将 `recoverTick` 推至 `currentTick + recoverInterval`；护盾耗尽后当 `currentTick >= recoverTick` 且未遭禁科技时满能重启护盾。

## 生产线装备

- 生产线（装备、科技或额外武器各自独立注册一个 `SupportUnitCreator`，EMP 仅禁科技源）首帧即产出 `create_count_per_time` 台 1 级召唤物（无 `start_time` 延迟），之后每 `create_duration` 产出一波，达到 `max_batch` 永久停止，当前注册存活子体达 `max_alive`（含现身中与当帧血量归零但未走死亡回调的子体，死亡回调后下一帧恢复计时）时暂停；余量不足满波时产出部分波。生产线不拖延战斗结束。
- **阵营归属**：`SpecialSupportUnitData.GetTeamController` 按宿主**当前阵营**产出（受控单位为控制方产出并套用控制方军官/科技/蓝图/塔技能，换阵营不重置计时）。
- **落点与现身**：按行内 `positions` 轮询偏移（跨波与跨同源创建器共享游标并循环，按宿主朝向旋转；单点且 `max_alive >= 2` 附加 `±1 m` 百进制随机散落；无位置表则在宿主半径内散落）。`appearType` 0/1 立即入场；其余各自维护独立倒计时（后产短现身者可先入场，同帧到期按创建序）。
- **同帧多线顺序**：开战按产出 `unitID`、来源 ID、宿主位置排序，`UpdateCreators` 逆序遍历（高 `unitID` 优先产出，战中新增线追加末尾）。

## 重要单位（Dominion Core）

- 佩戴 Dominion Core 的每台单位标记 `IsImportant`：当己方最后一台注册的重要单位阵亡（`DeadEffectSystem.Update` 顺序处理）或被控制离队时，立即以 `FightActor.DestroySelf`（穿透护盾、无伤害事件、来源记该最后重要单位）摧毁己方其余全部存活活跃单位（含正在回调中触发召唤物撤除效果，使其在途弹道失去加成）。
- **控制与待现身召唤**：控制会剥离活体重要单位的重要标记与 Dominion Core 属性并刷新技能间隔（保留已过时钟），不转移至控制方；叛变单位死后归还时恢复数据但不重新注册。正在现身的召唤物不在 `activeMeches` 中，可幸存于崩盘并维持战斗继续（待入场下一帧恢复索敌）。尚未抵达的行军单位已在活跃列表中，崩盘时一并自毁。

## 锚点

- 装备写入、条件、关联军官与耐久：`Equipment.AddData`、`Equipment.CheckCondition`、`EquipmentActiveCondition.LessOrEqualUnitCount`、`Equipment.SetOwner`、`Equipment.ReduceDurability`、`EquipmentData.equipmentActiveCondition`、`EquipmentData.equipmentActiveConditionParam`、`EquipmentData.relatedTDOfficerID`、`EquipmentData.roundDuration`、`TDOfficerEffect_MechParameter.MechTeamOnAddMech`、`TDOfficerEffect_MechParameterByEquipment`、`MechDataModifer.TryAddCommonData`、`SkillDataModifier.AddData`、`UnitUtility.IsEffectTarget`、`ReinforceItemData.scope`、`ItemData.limitedScene`、`OfficerData.equipmentIds`、`UnitManager.OnEnterDeployment`、`GameRule.replaceReinforceLabel`
- 增益、免疫、对空与再生护盾：`BuffEffectProvider.RegisterEffectEvent`、`BuffEffectProvider.ActiveCycle`、`BuffEffectProvider.GetOriginBuffCycleCtr`、`BuffCycleController.OnEnterFight`、`BuffCycleController.Active`、`BuffCycleController.Deactive`、`BuffCycleController.Update`、`BuffSystem.AddBuffByCheck`、`BuffSystem.DoAddBuff`、`BuffManager.AddBuff`、`BuffManager.AddIgnoredBuff`、`BuffManager.IsInvincible`、`IBuffData.IsDebuff`、`IgnoreBuffEffectSystem.Active`、`IgnoreBuffEffectSystem.OnEnterFight`、`IgnoreBuffEffectSystem.ApplyIgnoreBuff`、`IgnoreBuffEquipment.GetDuration`、`IIgnoreBuffDataSouce.GetIgnoredBuffs`、`EffectProvider.ActiveCheck`、`SuperDeploymentController.ExitTravel`、`FightEffectSystem.ActiveEffect`、`TeamFightEffectManager.TryGetFightEffectMananger`、`TeamTranslationSystem.IsTranslatedMech`、`AirAttackEquipment.GetIsInverseAirAttack`、`AirAttackEquipment.IsKeepAirAttack`、`AdvancedEnergyShieldIntensifyProvider.AddEffect`、`AdvancedEnergyShieldController.AddData`、`AdvancedEnergyShieldController.Update`、`GroupAdvancedEnergyShieldManager.Update`、`AdvancedEnergyShieldSystem.ActiveEnergyShield`
- 生产线与召唤定时：`TeamSupportUnitManager.OnFightStart`、`TeamSupportUnitManager.AddCreator`、`TeamSupportUnitManager.AddTemporaryCreator`、`TeamSupportUnitManager.Update`、`TeamSupportUnitManager.UpdateCreators`、`TeamSupportUnitManager.IsStepFinish`、`SupportUnitData.GetUnitID`、`SupportUnitData.GetID`、`SupportUnitTechnologyData.PositionDatas`、`SupportUnitEquipmentData.GetPositionDatas`、`UnitPositionDatas.GetPosition`、`SpecialSupportUnitData.GetPosition`、`SpecialSupportUnitData.GetRandomRange`、`IBuffTarget.GetRadius`、`SupportUnitCreator.Update`、`SupportUnitCreator.IsBatchMax`、`SupportUnitCreator.IsMaxLimit`、`SupportUnitCreator.CreateMech`、`SupportUnitCreator.AddMech`、`SupportUnitCreator.RemoveMech`、`SupportUnitCreator.GetCreateCount`、`SummonSystem.DoCreateMech`、`SummonSystem.AddMech`、`SummonSystem.CreateMech`、`SummonSystem.IsStepFinish`、`GRRandom.NextInRange`、`FightUtility.PositionComparer`、`FightMech.OnMechDead`、`FightMech.OnDead`、`FightTeamSystem.Update`、`FightController.AddModules`
- 重要单位与崩盘：`FightMech.SetImportantUnitData`、`FightMech.IsImportant`、`FightMech.RemoveImportantUnitEffect`、`FightMech.AddImportantUnitEffect`、`DeadEffectSystem.Update`、`DeadEffectSystem.TryProcessDeadImportantUnit`、`DeadEffectSystem.CheckTeamImportantUnit`、`DeadEffectSystem.OnMechChangeTeam`、`FightActor.DestroySelf`、`FightActor.ReduceLife`、`MechDataModifer.RemoveCommonData`、`SkillDataModifier.RemoveData`、`FightCoreSystem.TeamUpdate`、`FightCoreSystem.IsStepFinish`、`FightCoreSystem.TryDstroyTower`、`FightMech.Update`、`FightSkill.RefreshAttackInterval`

## 未确立

- 同编队两件装备叠加同一数值、装备等级锁（`IsLocked`）、耐久耗尽移除逻辑以及建筑/塔佩戴装备均尚未有实机样本覆盖。
