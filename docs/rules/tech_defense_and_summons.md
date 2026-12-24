# 防御、回复、重生与召唤科技（Defense, Rebirth & Summon Technologies）

本规则涵盖伤害分摊与网格增伤、反应装甲、产盾、残骸回收、维修阵列、重生、生产线、亡语召唤以及单位自带导弹拦截。战场护盾与拦截装置基线见 [contraptions.md](contraptions.md)，装备生产线见 [equipment_effects.md](equipment_effects.md#生产线装备)，禁科技通用规则见 [technology_effects.md](technology_effects.md#科技禁用switched-off)。

## 伤害分摊与网格增伤（Damage Sharing & Grid Integration）

- **动态编组**：同阵营同类型单位在 `Distance2D <= share_distance` 时联结成组（开战按 `ActorComparer` 分队链成初始组；每帧于 `RangeItemSystem` 之前先拆断裂组，孤立成员移出，再与邻近组/单兵合并；被控制换阵营同步迁移管理器）。
- **伤害分摊（`DamageShare`）**：首击经目标倍率、减伤与隐身结算后，由 `CalculateGroupDamage` 按 `trunc(damage / 含死者组人数)` 依组序向每个存活成员派发一次新 `HitDamageInfo`（余数与死者份额丢弃；子命中不吃倍率/减伤且强制置 `isDirectHit = false`，故被分摊的直扣 Buff 亦先由成员个人护盾吸收）。
- **网格增伤（`DamageChange`）**：不摊伤；组内成员变动时按 `rate × min(含死者人数, max_count) − rate` 向主技能写入 `DamageRate`（少于 2 人清零；作用于额外技能的行拒绝）。

## 反应装甲（Reactive Armor）

开战 `OnEnterFight`（行军抵达或战中入场于 `DoActive`）向单位写入 `AmplifyDamageRate`（如 `-0.8`）并记录次数（5 次）；每次造成 `damageReal > 0` 的命中扣除 1 次，归零即移除减伤（同帧后续命中即吃全伤）。死亡停用（`DoDeactive`）移除注册与计数，故重生后满次重启；EMP 禁用仅临时卸倍率而保留剩余次数。

## 产盾科技（Accumulator Shield）

`SpawnAdvancedShieldController` 挂于主技能，每计满 `attackCount + 已产数 × attackCountIncrement` 次主命中（不含次生伤害，未达 `maxTriggerTimes` 且未禁科技），即在单位当前位置生成一个无宿主、满能、单回合短生命周期（`IsShortLifeTime`）的己方战场护盾；禁科技卸载回调但保留计数，已产护盾独立存续。

## 残骸回收与维修阵列（Wreckage Recovery & Maintenance Array）

- **残骸回收**：激活后挂至全部通过范围检查的技能（含独立额外武器，按 `IsEquipmentEffect` 过滤忽略装备的技能）；每次命中记录受击单位并维持 40 帧窗口（EMP 禁用会注销并清空既有记录）。被记录单位阵亡 `OnDead` 时，所有存活、未满血、有记录且边到边距离达标的持有者（开战按 `SkillOwnerComparer` 排序，后续入场追加）平分 `max(1, trunc(deadMaxLife / 符合人数))`。召唤物先被 `SummonSystem.RemoveMech` 卸载阵营效果再读最大血量，但产线自带 `SupportUnitData.modifyData`（如 Electromagnetic Twin 的 `-100%` 生命）保留。
- **维修阵列（`RecoveryTech`）**：`RecoveryEffectSystem` 在 `StealthTechSystem` 后按字典插入序（部署期保持添加序，不随战前身份重排）每帧累加 `DeltaTime`，满 3 s（61 帧）清零并向范围内符合阵营与空地条件的单位回复 `levelLife + trunc(targetMaxLife × maxLifeRate)`（含自身；晚于当帧死亡结算）。

## 重生科技（Field Reassembly & Quantum Reassembly）

- **启动与保边**：`DeadRebirthController` 在 `DeadEffectSystem`（`OnDead` 之前）消耗剩余重生次数启动 `RebirthTask`。不跟随友军的单位（Field Reassembly）置 `isRebirthing`，令 `FightCoreSystem` 判定本方未败（塔不塌、敌方正在释放的连发弹道不中断）。所有技能在死时先退出（`ExitFight`），包括额外武器。
- **复活**：按索引更新任务（某任务结束移出列表时，紧随其后的任务当帧跳过计数），满 `costTime / dt`（100 帧 / 240 帧）后满血无治疗事件复活，重新加入活跃列表末尾（晚于同阵营老单位更新）、重激效果、刷新各技能首间隔并重建 RVO 代理（同步刷新缓存最大移速；首棵 RVO 树视其初速为 0），累加 `AddRebirthCount` 折减反应堆分值。召唤物经 `SummonSystem.RebirthMech` 重加阵营修正后满血；被控制单位在控制方复活且不归属原编队。
- **飞行员跟随（Quantum Reassembly）**：不置 `isRebirthing`（全员仅剩飞行员即判负）。生成 `RebirthSurvival` 飞向同阵营最近同类单位背后 50 个按距离（不稳定 `List.Sort`）排序的排布点（经理按死亡注册序更新）：超 50 m 先停 0.75 s 瞬移，否则 40 m/s 飞近至 0.5 m 内后每帧 0.04 插值并叠加周期摆动偏移（落点与偏移均抽本方随机数流）；最后 2.5 s 停飞升起；失去所有可跟友军即失败。

## 生产线与亡语召唤（Production Lines & Dead Summons）

- **科技生产线（`SupportUnitTech`）**：与装备生产线共用 `ISupportEffectDataSource`。支持 `appear_type` `0`/`1`（立现）、`5`（默认过渡 1 s）、`6`（行 `productTime` 过渡）、`7`（无代理生成并抽 ±1 m 偏移，延迟到点建代理按本体朝向落位）；位置空间 `0`/`1` 按根节点旋转偏移、`2` 按主体旋转；产线自带 `modifyData` 写入生命/伤害倍率（如 Mirage 1 血与 `-70%` 伤害）不受 EMP 影响。战中创建单位跳过产出自身的同型产线。
- **亡语召唤（`DeadSummonTech`）**：在 `DeadEffectSystem` 所有亡语控制器统一阶段（早于首个单位的 `OnDead`）于死点半径内随机散落召唤（不限空间域与出身，记录的 `unit_created` 早于 `unit_died`）。在 `OnDead` 级联回调中才死亡的单位（如 Dominion Core 全员自毁）因已停用效果，不会在下一帧触发重生或科技亡语。

## 单位导弹拦截（Missile Interception）

单位拦截器复用 [contraptions.md](contraptions.md#拦截装置) 拦截流程，并附加四项单位语义：
1. 随单位实时位置与当前阵营拦截，每单位含 `weapon_count` 个独立拦截槽；先发型（Mustang）锁定弹道时锁定主技能、回空闲时归还。
2. 开战前与建筑拦截组一并按 `ActorComparer` 排序，侧翼抵达追加至末尾。
3. 被控制换阵营后，拦截组仍留在原阵营更新列表原位，仅由新阵营经 `changeTeamsController` 发现（抵达前已被控者未订阅换边事件，新阵营暂不可发现）。
4. EMP 禁用立即清空锁目标、释放对弹道的预留伤害并归还主技能；单位阵亡仅移出列表。

## 锚点

- 伤害分摊与网格增伤：`MechGrounpEffectProvider.DoActive`、`MechGrounpEffectProvider.DoDeactive`、`MechGrounpEffectProvider.DisableEffect`、`MechGrounpEffectProvider.EnableEffect`、`TeamMechGroupManager.UpdateGroupInfo`、`TeamMechGroupManager.TrySplitGroup`、`TeamMechGroupManager.RebuildGroup`、`TeamMechGroupManager.LinkMeches`、`TeamMechGroupManager.AddMech`、`TeamMechGroupManager.RemoveMech`、`MechGroupInternal.Refresh`、`MechGroupInternal.RefreshMechData`、`MechGroupInternal.RemoveMechData`、`MechGrounpSystem.ChangeMechGroup`、`FightMech.SetGroup`、`FightCalculator.CalculateGroupDamage`、`FightCalculator.PerformHitTargetEffect`
- 反应装甲与产盾：`ReactiveArmorTech.GetDamageReduceRate`、`ReactiveArmorTechEffectProvider.DoActive`、`ReactiveArmorTechEffectProvider.DoDeactive`、`ReactiveArmorSystem.AddReactiveArmorOwner`、`ReactiveArmorSystem.RemoveReactiveArmorOwner`、`ReactiveArmorSystem.Init`、`FightController.IsFighting`、`FightController.OnActorHittedEvent`、`FightController.OnActorHitted`、`FightMech.GetDataFloatAddRate`、`FightMech.GetDataFloatReduceRate`、`SpawnAdvancedShieldController.PerformHitEffect`、`AdvancedEnergyShieldSystem.Create`、`GroupAdvancedEnergyShieldManager.Create`、`FightEnergyShield.IsShortLifeTime`
- 残骸回收与维修阵列：`TeamWreckageRecoveryManager.Add`、`TeamWreckageRecoveryManager.Update`、`TeamWreckageRecoveryManager.PerformTargetDeadEffect`、`TeamWreckageRecoveryManager.PerformRecoveryEffect`、`TeamWreckageRecoveryManager.RegisterTargetDeadEvent`、`TeamWreckageRecoveryManager.OnFightStart`、`WreckageRecoveryEffectProvider.DoActive`、`WreckageRecoveryEffectProvider.DisableEffect`、`WreckageRecoveryEffectProvider.EnableEffect`、`WreckageRecoveryTechnologyData.GetDistance`、`WreckageRecoveryTech.IsMainSkillEffect`、`WreckageRecoveryTech.IsExtraSkillEffect`、`WreckageRecoveryTech.IsEquipmentEffect`、`SkillDataModifier.AvaliableCheck`、`SkillManager.AddHitEffect`、`FightMech.OnDead`、`SupportUnitCreator.CreateMech`、`SupportUnitCreator.APPEAR_DURATION`、`DynamicMechLevel.Parent`、`SummonSystem.RemoveMech`、`FightEffectSystem.ClearEffect`、`FightEffectMananger.RemoveEffect`、`RecoveryTech.GetLife`、`RecoveryEffectProvider.DoActive`、`RecoveryEffectProvider.DoDeactive`、`RecoveryEffectProvider.DisableEffect`、`RecoveryEffectProvider.EnableEffect`、`RecoveryEffectSystem.AddRecoveryOwner`、`RecoveryEffectSystem.RemoveRecoveryOwner`、`RecoveryEffectSystem.EnableRecovery`、`RecoveryEffectSystem.DisableRecovery`、`RecoveryEffectSystem.OnEnterFight`、`RecoveryEffectSystem.Update`、`RecoveryEffectSystem.DoRecover`、`RecoveryEffectSystem.RecoveryDataInfo.Update`、`FightEffectSystem.Refresh`、`FightEffectMananger.AddEffect`、`FightTeam.PrepareActors`、`RangeTargetCalculator.CalculateRangeActors`
- 重生与亡语顺序：`DeadEffectSystem.Init`、`DeadEffectSystem.Update`、`FightEffectSystem.DeactiveEffect`、`DeadEffectProvider.Deactive`、`DeadEffectController.OnMechDead`、`DeadRebirthController.PerformDeadEffect`、`DeadRebirthController.CostRebirthCount`、`DeadRebirthController.Update`、`DeadRebirthController.OnFightExit`、`RebirthTask.StartTask`、`RebirthTask.Update`、`RebirthTask.RebirthMech`、`RebirthTask.rebirthCostTime`、`RebirthTask.TryGetNearestTeamMech`、`RebirthTask.UpdateReadyRebirth`、`RebirthTask.UpdateMoveState`、`RebirthTask.SetFollowTarget`、`RebirthTech.GetRebirthCostTime`、`RebirthTech.GetRebirthCount`、`RebirthTech.IsFollowOthers`、`FightMech.isRebirthing`、`FightMech.ForceRecoveryLife`、`FightMech.AddRebirthCount`、`FightMech.EnterFight`、`FightMech.ExitFight`、`SkillManager.EnterFight`、`SkillManager.ExitFight`、`FightSkill.EnterFight`、`FightSkill.ExitFight`、`FightSkill.RefreshAttackInterval`、`FightTeam.ActiveMech`、`FightEffectSystem.ActiveEffect`、`FightEffectSystem.AddEffect`、`FightCoreSystem.TryDstroyTower`、`FightCoreSystem.IsStepFinish`、`MotionController.EnterFight`、`RVOControllerFixed.Active`、`SummonSystem.RebirthMech`、`SummonSystem.AddMech`、`TeamTranslationSystem.OnMechDead`、`TeamTranslationSystem.AddTranslatedMech`、`FollowPointManager.Update`、`FollowPointManager.CreateNearestPoints`、`FollowPointManager.CreateFollowPoint`、`FollowPointManager.Follow`、`FollowPoint.UpdatePoint`、`RebirthSurvival.DoMoveSurvival`、`RebirthSurvival.MakeRandomOffest`、`RebirthSurvival.DoTransfer`、`RebirthSurvival.mRandom`、`GRRandom.NextInternal`、`FVector3.MoveTowards`、`FVector3.Lerp`
- 单位导弹拦截：`InterceptSystem.DoActive`、`InterceptSystem.OnChangeTeam`、`InterceptMissileEffectProvider.DoActive`、`InterceptMissileEffectProvider.DoDeactive`、`TeamInterceptSourceManager.OnFightStart`、`TeamInterceptSourceManager.Update`、`TeamInterceptSourceManager.GetInterceptSource`、`TeamInterceptSourceManager.GetCurrentTeamInterceptSources`、`TeamInterceptSourceManager.DoRemove`、`InterceptCtr_Group.Init`、`InterceptCtr_Group.DoRemove`、`InterceptCtrGroup_Mech.DoAdd`、`InterceptEffectBase.DoAdd`、`InterceptEffectBase.DoRemove`、`InterceptEffectBase.EnterPrepare`、`InterceptEffectBase.EnterIdle`、`InterceptEffect_FightMech_Preemptive.GetPos`、`InterceptEffect_FightMech_NoPreemptive.GetPos`、`InterceptEffect_FightMech_NoPreemptive.GetTeamController`、`InterceptEffect_FightMech_Preemptive.ChangeMechToLockState`、`InterceptEffect_FightMech_Preemptive.ChangeMechToUnlockState`、`FightSkill.ChangeToLockState`、`FightSkill.ChangeToIdleState`、`SkillLockState.Enter`、`SkillLockState.Exit`、`FightUtility.ActorComparer`

## 未确立

- 第二面产盾与战末残盾、残骸记录超时/均分低于缺血量、维修阵列恢复及两台同时到期、被控飞行员或被控召唤物重生（按名拒绝）、跟随点等距排序稳定性，以及禁科技状态下单位拦截器的启用恢复均仅从构建读出未完整实机覆证。
