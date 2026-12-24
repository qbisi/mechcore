# 机动、隐蔽与形态切换科技（Movement, Stealth & Mode Technologies）

本规则涵盖紧急隐身、光学隐匿、潜地减伤、阵地模式、松散阵型、灭火器、空地形态切换以及近战模式。潜地移动单位自身规则见 [underground.md](underground.md)，RVO 避障基础见 [rvo.md](rvo.md)，禁科技通用规则见 [technology_effects.md](technology_effects.md#科技禁用switched-off)。

## 紧急隐身（Emergency Armor）

- **单次触发**：`StealthTechSystem` 监听 `OnLifeChange`（治疗/吸血不触发；行军单位抵达后若已残血立即触发）。当存活且待触发单位扣血后 `life / maxLife <= share`（0.5），可见度置为 `Stealth` 并标为已触发（本场不再触发）。
- **显形与免疫**：模块于 `DeadEffectSystem` 与 `FightConstructionSystem` 之后每帧计时，超过时长（4 s 因定点数误差为 81 帧）恢复 `Normal`；战斗结束全员显形。隐身期间：除自杀外所有命中伤害在减伤后归零（护盾不耗）；`IsVisible` 为假，常规索敌与射程检查（含潜地攻击者）均跳过它，但已在飞弹道、溅射与扫射（仅查 `IsValidTarget(Stealth)`）仍可命中。目标隐身后攻击方移动态先转行进，技能于次帧攻击性检查结束攻击。

## 光学隐匿（Stealth Cloak）

`CloakSystem` 为每帧最先更新的模块（开战重置计数器至满值，行军单位亦保留满值并于抵达次帧进入隐匿）：主搜索器未置空闲标志（`IsIdle == false`，存活兜底搜索会置真，故敌方等待 Field Reassembly 期间不计数）且最近敌人在射程之外时，连续计数 50 帧进入 `Disappear` 隐匿态（仍可被锁定，但仅潜地移动者可打中）；条件破坏或任意技能成功触发攻击（含连发每发释放）即重置进入计时或触发 20 帧显形倒计时。禁科技或死亡立显。

## 潜地减伤（Subterranean Blitz）

标准 `BurrowTech` 不切入地下可见度（`IsEnterUnderGround == false`）。`BurrowSystem` 于 `WreckageRecoverySystem` 后按部署位置序更新：仅当主技能持有攻击目标时判定，若最近敌人（`nearestActor`，由索敌选择器顺带记录直至下次重搜）或攻击目标/锁目标距离 `< threshold`（50 m）则浮起，否则潜伏。潜伏直接向单位写入 `AmplifyDamageRate`（`-0.4`）数值修正，不产生 Buff；浮起、禁科技、阵亡或战末移除该修正。

## 阵地模式（Field Entrenchment）

- **开战扎根**：首间隔抽取与帧初预搜索在扎根之前（预搜索仍用未扎根射程）；`FightingState.Enter` 的 `OnEnterFight`（或行军抵达）写入主技能/生命修正、刷新血量，并切入 `MotionStopState` 满优先级锁定 RVO 代理（静止仍可按当前攻击者含接管移动的额外技能转向，且主副技能保持 ID 序开火）。
- **拆阵**：`SiegeModeEffectSystem` 倒序检查：主技能射程内存在敌方可见目标（不含独立建筑但含四叉树中的塔与拦截器）或主技能成功出招（连发每发释放、扫射完成）均重置计时；连续无敌达 7 s（141 帧）移除修正并按比例刷新血量，再经 0.3 s（6 帧 `GRTimer`）解除静止。EMP 禁用当帧拆阵且解禁不复原；战末技能先以扎根间隔刷新末帧时钟，再移除阵地修正。

## 松散阵型（Loose Formation）

`RVORadiusChangeProvider` 将移动半径（3.4）与近敌阈值（25 m）交予移动与 RVO 控制器：代理激活时若已写入半径则加入本单位类型避让组（同组同型两代理间按两倍移动半径避让，异型按原半径）；行军落地与延迟战场召唤因先建代理后激效果，故不入组但仍保留近敌切换。每帧移动前若锁目标边到边 `<= threshold` 切回内半径（1.5），否则用移动半径。

## 灭火器（Fire Extinguisher）

`TeamClearRangeItemManager` 于 `WreckageRecoverySystem` 与 `SiegeModeEffectSystem` 之间每 2 帧对所有活跃持有者按“火 → 酸 → 雾”顺序，以 `40 + floor(unitRadius)` 半径清除敌我重叠地形网格（圆形地形先栅格化并扣去覆盖其上的非转化火护盾格子，网格清零即移除）。行军中若部署后才研发该科技，激活未检行军标志可提前清场。

## 空地形态切换（Aerial Mode & Land Cruiser）

- **域与高度**：激活时 `SetTechFly` 将 `isFly` 翻至类型相反域、迁移 RVO 图层并立即 `SetPosition` 应用新高度；对空攻击标志按 `GetIsInverseAirAttack` 反转写入受影响技能（禁科技立即卸载对空反转，早于物理降落/起飞定时器）。
- **1 秒延时回调**：EMP 禁用启 `1 s` `GRTimer`（在另一回调内创建则当帧首更）于到期切换回类型域；恢复时若处于类型域则立即切回科技域并重挂回调。`DoDeactive`（阵亡）不停止未到期定时器，回调也不校验 `IsAlive`，故死前清 EMP 挂起的回调仍可在死后改变阵亡单位的 `IsFly`（影响保持该死锁的敌方空/地射程读取）。
- **按域军官刷新**：空/地条件军官（如 Aerial Specialist）在 `IUnitStateModifiler` 数据增删瞬间由 `RefreshOtherEffect` 立即同步增删（不待物理延时），并遍历全部技能调用 `RefreshDatas` 重算无抖动间隔。

## 近战模式（Melee Mode）

`MeleeModeEffectSystem.AddOwner`（行军单位于抵达时）添加永久先发近战技能并启用无装填弹药池 `AmmoSkillPool`（主技能 20 发，共存不兼容加载型额外技能如 Dual Wield 时合并加弹共享）；本科技设 `ignoreElectricEffect`，不受 EMP 影响。每发消耗 1 弹，耗尽于攻击结束（早于武器转向与高 ID 额外技能更新）及技能末统一检查，立即永久锁定主技能与不兼容额外技能、回正并禁用机甲主体（`DisableBody`，此后按根节点转向与测角）、强制满血（无视禁回复且不显血条），静止过渡 1.5 s 后切换近战技能接管移动并写入永久生命/移速/伤害修正（战末卸载）。

## 锚点

- 紧急隐身与光学隐匿：`StealthTechSystem.OnLifeChange`、`StealthTechSystem.CheckActiveStealth`、`StealthTechSystem.ActiveStealth`、`StealthTechSystem.Update`、`StealthTechSystem.EndStealth`、`StealthTechSystem.DisableStealthTech`、`StealthTechSystem.EnableStealthTech`、`FightCalculator.PerformHitTargetEffect`、`FightActor.ReduceLife`、`AttackTargetFilter.Check`、`SkillAttackRangeChecker.IsActorInAttackRange`、`MotionAttackState.Update`、`SkillAttackState.Update`、`SkillAttackableChecker.Check`、`MoveAbilityDynamicTech.GetDelayEnter`、`MoveAbilityDynamicProvider.DoActive`、`TeamCloakManager.OnEnterFight`、`CloakController.Update`、`FightController.AddModules`
- 潜地减伤与阵地模式：`BurrowEffectProvider.DoActive`、`BurrowEffectProvider.DoDeactive`、`BurrowEffectProvider.DisableEffect`、`BurrowEffectProvider.EnableEffect`、`BurrowEffectProvider.AddEffect`、`BurrowSystem.AddMech`、`BurrowSystem.Active`、`BurrowSystem.Deactive`、`SuperDeploymentController.ExitTravel`、`FightEffectSystem.ActiveEffect`、`TeamBurrowManager.Update`、`TeamBurrowManager.GetDistanceToTarget`、`TeamBurrowManager.GetDistanceToAttackTarget`、`TeamBurrowManager.TryBurrowDown`、`TeamBurrowManager.TryBurrowUp`、`TeamBurrowManager.OnFightStart`、`TeamBurrowManager.OnFightEnd`、`TeamBurrowManager.ActiveEffect`、`BurrowTech.GetAmplifyDamageRate`、`BurrowData.GetAmplifyDamageRate`、`FightMech.AddData`、`FightMech.RemoveData`、`FightMech.GetNearestActor`、`FightSkill.GetNearestActor`、`SkillSearchTargetController.PerformSearch`、`SkillSearchTargetController.PerformNormalSkillSearch`、`ScoreRatingTargetSelector.Selector.Select`、`ScoreRatingTargetSelector.Selector.Calculate`、`SiegeModeEffectSystem.AddSiegeModeOwner`、`SiegeModeEffectSystem.OnEnterFight`、`SiegeModeEffectSystem.AddEffect`、`SiegeModeEffectSystem.Update`、`SiegeModeEffectSystem.ResetTimer`、`SiegeModeEffectSystem.RemoveEffect`、`SiegeModeEffectSystem.EndSiegeMode`、`SiegeModeEffectSystem.RemoveSiegeModeOwner`、`SiegeModeEffectSystem.OnExitFight`、`SiegeModeEffectProvider.DoActive`、`SiegeModeEffectProvider.DisableEffect`、`AttackPerformer.Update`、`ProjectileMultiAttackPerformer.TryPerformEffect`、`NormalAttackPerformer.TryPerformEffect`、`SweepAttackPerformer.TryPerformEffect`、`FightingState.Exit`、`FightSkill.ExitFight`、`SkillAttackController.AttackingController.Update`、`MotionStopState.Enter`、`MotionStopState.Update`、`MotionController.CalculateTargetDirection`、`IAttacker.IsAttackTargetInAttackRange`、`IAttacker.RotateWeaponTo`、`SkillManager.SortSkills`、`SkillAttackState.TryPerformAttack`、`RVOControllerFixed.Lock`
- 松散阵型与灭火器：`RVORadiusChangeProvider.DoActive`、`RVORadiusChangeProvider.DisableEffect`、`RVORadiusChangeProvider.EnableEffect`、`MotionController.ActiveRVOChangeRadius`、`MotionController.DisableRVOChangeRadius`、`MotionController.EnableRVOChangeRadius`、`MotionController.TryUpdateRVOChange`、`MotionController.IsTargetInRVONearRange`、`MotionController.Update`、`MotionController.EnterFight`、`MotionController.ActiveMoveFunction`、`RVOControllerFixed.Active`、`RVOAgentFixed.EnableTeamRadius`、`RVOAgentFixed.SetTeamRadius`、`RVOAgentFixed.GenerateNeighbourAgentVOs`、`FightMech.GetMechID`、`FightMech.GetLockTarget`、`SummonSystem.DoCreateMech`、`SuperDeploymentController.FinishTranvel`、`ClearRangeItemTech.GetRadius`、`ClearRangeItemTechData.GetRangeItemTypes`、`ClearRangeItemEffectProvider.AddEffect`、`ClearRangeItemEffectProvider.DoDeactive`、`ClearRangeItemEffectProvider.DisableEffect`、`ClearRangeItemEffectProvider.EnableEffect`、`TeamClearRangeItemManager.Update`、`TeamClearRangeItemManager.RemoveRangeItemGrids`、`RangeItemController.Query`、`RangeItemController.RemoveGrids`、`RangeItemController.Remove`、`RangeItem.GetCircleRange`、`RangeItemEffectLayerGrid.ConvertToGrid`、`RangeItemEffectLayerGrid.GenerateGrid`、`AdvancedEnergyShieldSystem.GetActiveEnergyShields`、`GridBlockInt.TryDisableGrid`
- 空地切换与近战模式：`FightMech.SetTechFly`、`FightMech.SetPosition`、`FightMech.IsFly`、`FightMech.OnDead`、`FightMech.ExitFight`、`RVOControllerFixed.RefreshMainLayer`、`FlyTechEffectProvider.DoEnableOutOfFight`、`FlyTechEffectProvider.EnableEffect`、`FlyTechEffectProvider.DisableEffect`、`FlyTechEffectProvider.DoDeactive`、`FightEffectMananger.RefreshOtherEffect`、`UnitStateTypeExtension.IsIncompatibleType`、`EffectProvider.IsLockedEffect`、`BuffManager.Clear`、`CBEC_DisableTechnology.Exit`、`FightEffectSystem.DeactiveEffect`、`FightSkill.GetAttackRange`、`MeleeModeEffectSystem.AddOwner`、`FightSkill.IsAmmoConsumer`、`PermanentPreemptiveActiveConditionAmmoEmptyController.CheckCanActive`、`SkillManager.ActivePermanentPreemptiveSkill`、`PreemptiveSkillController.StartActiveTransition`

## 未确立

- 光学隐匿在隐匿中被 EMP 或显形中解禁、潜地减伤/松散阵型/灭火器解禁恢复、潜地减伤用于重生或编组/批武器单位（按名拒绝），以及灭火器清除油转火与召唤物灭火等分支仅从构建读出尚未有独立实机夹具。
