# 侧翼行军单位（Travelling Units / Super Deployment）

部署在两侧翼的编队开战时处于行军（travelling）态：首帧即站在布局坐标处、初始残血、每秒回复一次、行军时间届满后全员同时抵达。抵达前可被索敌与击杀，但自身不行动。常量 `superDeploymentLifeRate`（`0.4`）与 `superDeploymentTravelTime`（`8 s`）见 `catalogs/constants.super_deployment`。

## 在场但不更新

- 行军单位自开战起即在 `FightTeam.activeMeches` 中计入存活，可被敌方索敌与击杀，也会执行开战预搜索拿到首个锁定（但攻击目标需抵达后首次更新才搜索）。
- `FightCoreSystem.TeamUpdate` 跳过 `IsSuperDeployment` 单位的 `FightMech.Update`（含胜负已决排空期，直至最终 `ExitFight` 才清锁离态）：技能不索敌/开火/冷却、移动不推进、增益不走表、无 RVO 代理（`MotionController.EnterFight` 跳过 `RVOControllerFixed.Active`，其他单位直接穿过）。战斗因待决召唤短暂停歇时不重置其已抽攻击间隔，行军时钟每帧只计一次。

## 残血、定时回血与同步抵达

`SuperDeploymentController.EnterTravel` 将初始血量设为 `trunc(max_life × superDeploymentLifeRate)`（Q32.32 乘积截断）。每方一个控制器，在 `InterceptSystem` 之后按序更新：

1. 将逻辑帧长累加至 `travelTime` 与 `recoveryTime`；
2. 当 `recoveryTime >= 1 s`（`FPoint.op_GreaterThanOrEqual`，含 43-raw 容差）时减去 `1 s`，为所有存活行军单位回复 `max_life × (1 - rate) / travelTime`（因 20 帧 = `1 s - 16 raw`，前两次回血在第 20、40 帧，第三次在第 61 帧，第 8 次与抵达同在第 161 帧）；
3. 当 `travelTime >= TravelTime()` 时，`FinishTranvel` 按列表顺序先激活移动（创建 RVO 代理，经历零坐标[首棵树](rvo.md#首棵树)）再退出行军态。`TravelTime() = base × (1 + superDeploymentTimeChangeRate)`；Quick Teleport 写入 `-0.5` 将行军减半（不可叠加两份）。

行军中阵亡的单位在当帧行军更新后经 `OnMechDead` 移出；但 `FinishTranvel` 处理整个留存列表，因此抵达当帧被打至 0 血的单位仍先退出行军再跑死亡回调（普通单位在 `DeadEffectSystem.Update` 死亡回调后停用效果，召唤单位在 `FightMech.OnDead` 内部停用）。战斗可带着仍在行军的单位直接结束；战斗提前退出时 `OnExitFight` 调用 `ExitTravel` 激活效果但不激活移动（按当前阵营归属处理，含行军中被控制的单位）。

## 战前修正与抵达激活

- **静态属性修正**：军官、科技、装备、能量塔技能在构图期通过 `AddData` 照常写入（不区分行军），因此初始残血与回血均按修正后的最大生命计算。
- **由 `ActiveCheck` 门控的效果推迟至抵达激活**：
  - 侧翼放置时 `OnEnterSuperDeployment` 调用 `DeactiveEffect` 停用效果，抵达时 `ActiveEffect` 统一开启；
  - 领域索敌科技（`SearchTargetSpecificProvider`）行军期间移除专属射程/评分偏置并回退 `Normal` 索敌，抵达后恢复 `DistanceIntensify`；
  - 额外武器行军中无论开/关都不更新，抵达后行为完全一致，因此录制忽略行军期技能状态（[mcfr.md](../spec/mcfr/mcfr.md#武器技能skills)）；
  - 生产线（`SupportUnitProvider`）行军中禁用但计时继续，抵达首帧（第 161 帧）即产出首波；
  - 随身 Barrier（`AdvancedEnergyShieldProvider`）行军中处于未激活空能量态，抵达时满能激活并排在己方现存护盾之后；若抵达时受 EMP 禁科技，仍先满能激活再由禁用保存能量，待 EMP 结束后恢复；
  - 个人护盾与自愈（`EnergyShieldProvider`、`AutoRecoveryEffectProvider`）行军中关闭，抵达时满盾开启/重新计时。

## 锚点

- 行军跳过与 RVO 延迟激活：`FightCoreSystem.TeamUpdate`、`FightMech.IsSuperDeployment`、`MotionController.EnterFight`、`RVOControllerFixed.Active`、`FightController.AddModules`
- 残血、回血、抵达与死亡/退场：`SuperDeploymentController.EnterTravel`、`SuperDeploymentController.Update`、`SuperDeploymentController.TravelTime`、`SuperDeploymentController.FinishTranvel`、`SuperDeploymentController.OnMechDead`、`SuperDeploymentSystem.OnExitFight`、`SuperDeploymentController.OnExitFight`、`SuperDeploymentController.ExitTravel`、`DeadEffectSystem.Update`、`FightMech.OnDead`、`FightMech.IsSummonMech`
- 效果停用与抵达激活：`EffectProvider.AddEffect`、`EffectProvider.ActiveCheck`、`EffectProvider.IsLockedEffect`、`BattleSystem.OnEnterSuperDeployment`、`FightEffectSystem.DeactiveEffect`、`FightEffectSystem.ActiveEffect`、`ExtraSkillProvider.DisableSkill`、`SearchTargetSpecificProvider.DoDeactive`、`SearchTargetSpecificProvider.DoActive`、`FightSkill.ChangeSearchTargetType`、`SupportUnitProvider.Deactive`、`SupportUnitProvider.Active`、`SupportUnitSystem.Disable`、`SupportUnitSystem.Enable`、`AdvancedEnergyShieldProvider.DoDeactive`、`AdvancedEnergyShieldProvider.DoActive`、`AdvancedEnergyShieldSystem.ActiveEnergyShield`、`FightEffectMananger.ActiveEffect`、`FightEffectMananger.RefreshOtherEffect`、`AdvancedEnergyShieldProvider.DisableEffect`、`AdvancedEnergyShieldProvider.EnableEffect`、`AdvancedEnergyShieldController.Disable`、`AdvancedEnergyShieldController.Enable`、`EnergyShieldProvider.DoDeactive`、`EnergyShieldProvider.DoActive`、`AutoRecoveryEffectProvider.DoDeactive`、`AutoRecoveryEffectProvider.DoActive`、`AutoRecoverySystem.RemoveMech`、`AutoRecoverySystem.AddMech`

## 未确立

- 双方行军单位在列表中的精确排序依据（超出当前录制一致的身份序）以及未实测覆盖的通用 `EffectProvider` 子类抵达行为尚未逐一验证。
