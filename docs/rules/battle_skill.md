# 战场技能（Battle Skills）

本规则覆盖标准 1v1 布局中面向位置释放的指挥官战场技能（`CommanderSkillGroupData` 各子表；指向单位/建筑的部署技能见 [action_legality.md](action_legality.md) 与 [commander_skills.md](commander_skills.md)，完整名称与 ID 对照见 [docs/terminology/commander_skills.md](../terminology/commander_skills.md)）。

## 技能分类与坐标契约

标准 1v1 位置技能共 22 项（其中 `mobile_beacon` `1500001` 来自蓝图、`mobile_beacon_card` `1500002` 来自增援卡，可共存且共用冷却与路径规则；`heavy_missile_strike` `300016` 仅由 Missile Specialist 发放，几何与时机同 `missile_strike`）。坐标分量必须为 `i32` 整数且坐标数严格匹配 `GetEffectPositionCount()`（单点 1、线形 `[起, 终]` 2、信标 3）。

| 类型 | 代表技能 | 坐标数 | 几何 | 地图规则 |
| --- | --- | ---: | --- | --- |
| 增益/减益圆 | `electromagnetic_impact/blast`、`photon_emission` | 1 | `circle` | `overlap` |
| 单圆打击 | `missile_strike`、`heavy_missile_strike`、`nuke`、`orbital_javelin` | 1 | `circle` | `overlap` |
| 随机圆打击 | `orbital_bombardment`、`lightning_storm` | 1 | `random circle` | `overlap` |
| 线形打击/地形 | `ion_blast`、`incendiary/sticky_oil/acid/smoke_bomb` | 2 | `line` | `overlap` |
| 空投护盾 | `shield_airdrop` | 1 | `circle` | `center` |
| 召唤支持 | `underground_threat`、`rhino_assault`、`wasp_swarm`、`mobilize_battleship`、`vulcans_descent` | 1 | `support circle` | `summon` |
| 移动信标 | `mobile_beacon`、`mobile_beacon_card` | 3 | `path` | `contained` |

## 几何范围与目标区域

- `CommanderSkillData.PreProcess()` 将 `CircleSingle` 预处理为 `subEffectRange = effectRange`、`subEffectCount = 1`。对 `line` 而言 `subEffectRange` 是全宽而非半径；对 `random circle`，`effectRange` 为分布外半径、`subEffectRange` 为单子效果半径。
- 地图规则基于 [map.md](map.md#棋盘区域与地图边界) 的 `720 × 620 m` 全图：`contained` 要求全路径在内；`center` 要求中心在内；`overlap` 仅要求足迹相交；`summon` 要求中心缩进至少 `subEffectRange`。
- **敌塔排斥**：召唤技能与 `shield_airdrop`（`AreaExtendExcludeCrystal`）使用原生 `FVector3.Distance`（含 `FPoint.RawSqrt` 近似误差），拒绝距任一敌塔中心 `<= protectionRange + subEffectRange` 的释放点。

## 落地时序（`CSRC_Common`）

设 `S = startTime`、`T = subEffectMoveTime`、`v = subEffectMoveSpeed`，整帧数 `s = trunc(S / dt)`、`m = trunc(T / dt)`（首帧为 tick 1）：
- **准备态**从 tick 1 计数，于 `P = max(1, s - m)` 交接至执行态（不于当帧更新执行态）。
- **执行态**于 `P + 1` 激活首子效果（子效果于 `P + 2` 开始自 `v × min(S, T)` 下落；若 `v = 0` 则原地完成且不测护盾），落至 `subEffectDefaultHeight` 当帧结算（`S <= T` 落于 `s + 3`，`S > T` 落于 `s + 2`；无速度技能落于 `max(1, s) + 2`）。
- **多子效果**：随机圆（开战前用己方流按 0.1 m 奇进偶舍在 `effectRange - subEffectRange` 内抽点）与线形（沿起终均分）按 `s + I × k - m` 逐帧至多激活一个。

## 增益与减益技能

- **Electromagnetic Impact / Blast**：有害 Buff（`IsHarmful`），落地波及范围（边缘相交）内**双方**空/地存活单位（蓝先红后、按目标树序，不含建筑与塔），施加减速与禁科技 Buff（divide 0 仅与同行刷新）。不穿盾：下落遇盾即在盾面引爆，对范围内护盾造成 `energyShieldDamage`（20000），并豁免中心位于己方护盾内的单位（名单在伤盾前采集，破盾当次仍豁免）。
- **Photon Emission**：无速度（第 14 帧落地、不检盾、可在盾内生效）、非有害 Buff，仅作用于**己方**范围内单位，减伤 30% 并赋予 20 s 无敌（免疫所有 `IsDebuff`）。

## 召唤与空投

- **创建器**：落地当帧在所有单位与弹道更新后产出首波，之后每 `createInterval` 产出直至 `maxCount`（死后不补）；创建器按原生 `FPoint`（43-raw 容差）存活至 `startTime + lifeTime` 且期间阻止战斗结束。单召唤落点精确，多召唤用己方流在 `effectRange` 内按 0.01 m 散落（X 后 Z）。
- **召唤体属性与现身**：1 级、无编队、不吃经验，继承己方军官/科技/能量塔技能（阵亡当帧死亡回调清除效果，故在途弹道落地失加成）。创建时先插目标树再移除进入 1 s 现身延迟（树分裂与重排序被保留！），期间锁定 RVO 代理且保塔不败；1 s 后在帧初定时器（按注册序，早于模块更新）正式入场并抽首间隔。
- **空投砸落（`appearType = 2` 非飞行，如 Rhino / Vulcan）**：入场时按自身碰撞半径对双方空/地单位与建筑造成等同自身生命的特殊伤害（无主、跳过塔、`IsInterceptByAdvancedEnergyShield = false` 不检盾不伤盾），随后自身扣除等额总伤（直扣不吃减伤）。

## 伤害打击与空投护盾

- **单圆/随机圆/线形伤害打击**：无主特殊攻击（跳过塔，波及双方空/地单位与建筑，建筑减伤率当前为 0）。不穿盾打击下落撞盾提前在盾面外推 0.5 m 引爆；穿盾打击（如 Orbital Javelin）关闭 `IsInterceptByAdvancedEnergyShield` 直伤盾内单位且不伤盾；`isDirectHit = true`（Orbital Javelin）绕过个人盾与 `OnHitted`。附带 Buff 的打击（Lightning Storm）先扣血再对存活且不在己方盾内的单位挂减速。
- **Shield Airdrop**：下落无视全部护盾，落地生成满能己方战场护盾（排在现有盾之后，跨回合满能留存并按位置排序）。

## 移动信标

- `CSRC_WayPoint` 为两段 40 m 宽路径（客户端鼠标输入每段单精度截断限约 200 m，战斗内核不重截断）。开战时选中距起点 40 m 内己方单位（已有信标者保留原信标），赋予 `MoveAttackCommand` 取代 `AutoMoveBehaviour` 并沿首段定初始朝向。
- **行军与边走边打**：目标点沿当前段延伸 20 m（距终点 20 m 内切下一段，末段完回自动移动）。近战遇敌停步；远程仅在敌方位于剩余段半宽/终点全宽内（`LineRange.Overlaps` 原生定点序）且边到边进入射程（上限 140 m）时停步，否则边走边打（无主体全向开火单位按主武器 `IsFreeFire` 朝速度方向转向）。
- **强活跃语义**：命令 `IsActive`/`IsIdle` 为常量——目标阵亡于射程内、冷却中保留可攻击目标（含独立/额外武器持移动权，但仍检隐匿可见度）或胜负已决后均不闲置，超射程才转移动；无锁时武器/主体朝速度转向（除非额外攻击者仍持有超射程目标）。战斗退出、阵亡复活或被控制转阵营（`CSRC_WayPoint.OnMechChangeTeam`）均立即取消信标命令。

## 锚点

- 分类、预处理、区域与敌塔排斥：`CommanderSkillGroupData.damageCommanderSkills`、`CommanderSkillGroupData.supportUnitCommanderSkills`、`CommanderSkillGroupData.wayPointCommanderSkills`、`CommanderSkillManager.AddCommanderSkill`、`CommanderSkillManager.CanReleaseCommanderSkill`、`CommanderSkillManager.CalculateAttackPositions`、`CommanderSkillData.PreProcess`、`CommanderSkillData.subEffectRange`、`CommanderSkillEffectRangeType.CircleSingle`、`CommanderSkillTargetType.AreaExtendExcludeCrystal`、`CommanderSkillBase.GetEffectPositionCount`、`CommanderSkillBase.GetSubEffectTime`、`CommanderSkillBase.GetSubEffectMoveSpeed`、`CommanderSkillBase.CanCrossAdvancedEnergyShield`、`CommanderSkillBase.IsHarmful`、`CS_WayPoint.GetEffectPositionCount`、`ReleaseCommanderSkillController.CanRelease`、`LineRange.width`、`TowerDefaultData.protectionRange`
- 准备/执行状态机、落点抽样与护盾中断：`CS_Buff.CreateReleaseController`、`CS_Buff.CreateSubEffectController`、`CS_Buff.IsHarmful`、`CS_Buff.ChangeHitEnergyShieldDamage`、`CS_Buff.IsChangeHitEnergyShieldDamage`、`CS_Damage.CreateReleaseController`、`CS_Damage.CreateSubEffectController`、`CSRC_Common.OnFightStart`、`CSRC_Common.ActiveSubEffect`、`CSRC_Common.InterruptSubEffect`、`CSRS_Prepare.Update`、`CSRS_Perform.Enter`、`CSRS_Perform.Update`、`CSRS_Perform.ActiveSubEffect`、`FSMState.Update`、`SimpleFSM.ChangeState`、`CommanderSkillReleaseState.CommanderSkillReleaseState`、`CommanderSkillSubEffectAgent.Update`、`CommanderSkillSubEffectAgent.IsHitEnergyShield`、`CommanderSkillSubEffectAgent.OnHitEnergyShield`、`CommanderSkillSubEffectController.PerformNegativeEffect`、`CommanderSkillSubEffectController.PerformPositiveEffect`、`CommanderSkillSubEffectController.PerformHitEffect`、`CommanderSkillSubEffectController.IsDamageEffect`、`CommanderSkillSubEffectController.InterruptEffect`、`GRRandom.NextFixInRange10`、`GRRandom.NextFixInRangePrecision`、`FPoint.RoundToInt`、`FPoint.Round`、`FVector3.ClampMagnitude`
- 增益、打击、空投护盾与召唤：`BuffData.IsHarmful`、`BuffData.HarmfulCheck`、`BuffData.IsSameBuff`、`Buff.Reset`、`BuffSystem.AddBuff`、`BuffManager.AddBuff`、`CBEC_DisableTechnology.Enter`、`FightMech.DisableTechnology`、`FightMech.IsBuffTarget`、`FightMech.IsSummonMech`、`FightMech.IsSimulateMech`、`CommanderSkillDamageProvider.GetDamage`、`CommanderSkillDamageProvider.GetEffectTargetType`、`CommanderSkillDamageProvider.IsSpecialAttack`、`SupportUnitDamageProvider.GetDamage`、`SupportUnitDamageProvider.IsSpecialAttack`、`DamagePerformer.PrepareRangeTargets`、`DamagePerformer.PerformHitTargetsEffect`、`RangeTargetCalculator.CalculateRangeActors`、`RangeTargetCalculator.CalculateRangeActorsInternal`、`FightCalculator.IsActorInEnergyShield`、`FightCalculator.CalculateHitActorDamage`、`FightCalculator.PerformHitTargetEffect`、`FightCrystal.IsTower`、`FightConstruction.GetSpecialDamageReduceRate`、`CS_EnergyShield.CreateSubEffectController`、`CS_EnergyShield.CanCrossAdvancedEnergyShield`、`CS_EnergyShield.IsShortLifeTime`、`CS_EnergyShield.IsResetNextRound`、`AdvancedEnergyShieldEffectController.PerformEffect`、`AdvancedEnergyShieldSystem.Create`、`GroupAdvancedEnergyShieldManager.Create`、`GroupAdvancedEnergyShieldManager.OnFightEnd`、`GroupAdvancedEnergyShieldManager.OnFightStart`、`CSD_EnergyShield.GetAdvancedEnergyShieldValue`、`CS_SupportUnit.CreateReleaseController`、`CS_SupportUnit.CreateSubEffectController`、`CSD_SupportUnit.maxCount`、`CSD_SupportUnit.PreProcess`、`SupportUnitEffectController.PerformEffect`、`SupportUnitSystem.AddTemporaryCreator`、`SupportUnitCreator.Update`、`SupportUnitCreator.IsFinished`、`SupportUnitCreator.APPEAR_DURATION`、`SupportUnitCreator.OnMechEneterFight`、`SupportUnitCreator.PerformAirDropDamage`、`TeamSupportUnitManager.Update`、`TeamSupportUnitManager.IsStepFinish`、`SummonSystem.CreateMech`、`SummonSystem.DoCreateMech`、`SummonSystem.CreateMechDelay`、`SummonSystem.AddMechDelay`、`SummonSystem.RemoveMech`、`SummonSystem.HaveProcessingMech`、`FightController.CreateMech`、`FightController.DestroyMech`、`FightController.Update`、`FightTeam.AddMech`、`FightTeam.AddActor`、`FightTeam.AddTower`、`FightTeam.AddConstruction`、`FightTeam.ActiveMech`、`FightTeam.DeactiveMech`、`FightQuadtreeNode.Split`、`FightQuadtreeNode.RemoveElement`、`DeadEffectSystem.Update`、`FightEffectSystem.AddEffect`、`FightEffectSystem.ClearEffect`、`FightEffectSystem.AddProviderDataSource`、`TeamFightEffectManager.TryGetFightEffectMananger`、`FightCoreSystem.TryDstroyTower`、`ExpSystem.IsValidOwner`
- 移动信标命令与运动交互：`CSRC_WayPoint.OnFightStart`、`CSRC_WayPoint.AddMech`、`CSRC_WayPoint.RemoveMech`、`CSRC_WayPoint.OnMechChangeTeam`、`PilotAI.SetCommand`、`PilotAI.Update`、`PilotAI.ExitFight`、`MechCommand.Cancel`、`MoveAttackCommand.RefreshCurrentTargetInfo`、`MoveAttackCommand.Perform`、`MoveAttackCommand.IsEnableAttackMove`、`MoveAttackCommand.CalculateMoveLineRange`、`MoveAttackCommand.IsIdle`、`MoveAttackCommand.IsActive`、`FightMech.ExitFight`、`FightMech.RotateBodyTo`、`MotionController.Move`、`MotionController.ChangeToAutoMove`、`MotionController.CalculateTargetDirection`、`MotionAttackState.Update`、`MotionAttackState.AttackRotate`、`MotionAttackState.AttackMove`、`MotionMoveState.Enter`、`MotionMoveState.NormalRotate`、`LineRange.Overlaps`、`FightActor.Distance2D`、`FightTransform.Distance2D`、`FightUtility.CalculateIsDistanceFromPointToLineBiggerThanValue2D`、`FVector2.RawSqrMagnitude`、`FVector2.RawDot`、`FVector2.RawCross`、`FightSkill.IsAttackTargetInAttackRange`、`FightSkill.TryGetValidAttackTarget`、`FightSkill.GetLockTarget`、`SkillAttackRangeChecker.IsAttackTargetInAttackRange`、`SkillAttackRangeChecker.IsActorInAttackRange`、`IAttacker.RotateWeaponTo`、`RVOSimulatorFixed.IsUpdateFrame`、`RVOSimulatorFixed.DoFixedUpdate`、`RVOControllerFixed.Move`

## 未确立

- Lightning Storm 在护盾旁写 Buff、召唤首间隔抽样点与现身期 RVO 零速的源码路径、空投自毁边界、带固定偏移/限波的召唤支持技能、Electromagnetic Blast 独立夹具，以及地图边缘/敌塔边界规则在训练场的逐点实测均尚未覆盖。
