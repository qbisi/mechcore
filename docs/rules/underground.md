# 潜地移动（Underground Movement）

`MechData.moveType == Underground` 的单位（Sandworm）通过 `UndergroundMoveAbility` 潜入地下行进、破土后攻击。四项配置参数位于 `catalogs/units.json`（`units.sandworm.underground`）：`enter`（潜入时长）、`exit`（破土时长）、`exit_keep`（破土期保持隐匿时长）与 `attack_range`（破土触发距离 `undergroundExitRange`）。

## 潜入与破土状态转换

- `ChangeToMoveState`（未在地下时）、`ChangeToAttackState` 与 `MotionMoveState.ChangeToIdle` 均经 `UndergroundMoveAbility` 进入 `TransitionState`（`ChangeToIdleState`/`ChangeToStopState` 不经过）：进移动触发 `EnterMoveBegin`（潜入），出移动触发 `ExitMoveBegin`（破土）；空闲转攻击则等待 1 帧后于过渡首帧进入目标态。
- 过渡期间仅推进能力计时（每帧累加逻辑帧长，20 帧 = 1 s，以 `FPoint` 比较）；届满当帧进入预设目标态（攻击中途结束不覆盖排队的下一态），下一帧才更新该态。
- **技能停用与时钟暂停**：过渡起止调用 `SkillManager.Deactive` 中止攻击并丢锁（已空闲技能保留攻击目标，其余进 Idle 并清目标与等待；携移动信标命令进 Idle 时立即重搜）。技能管理器停用期间不推进攻击冷却时钟，也跳过终局非战斗技能更新（故排队中的破土在胜负已决排空期仍可触发 Replicate）。
- **RVO 锁定与地下隐匿**：过渡期 `RVOControllerFixed.Lock` 将代理锁在碰撞优先级 11、权重 1（不移动、下边界速度归零）；`EnterMoveEnd` 将可见度设为 `Hide`、技能进入 `EnterHoldFire`（仅更新主技能）并切至地下 RVO 层。破土经 `exit_keep` 后显形，结束时还原地面层与优先级。
- **破土距离判定**：地下移动不查技能射程，仅由 `UndergroundMoveAbility.IsLockTargetInRange` 测**锁定目标**（非沿途城墙）边到边 `Distance2D` 是否落入 `undergroundExitRange`（移动信标命令下即使技能仅持存活回退锁仍检此距）。技能仍独立在自身更新中开火（空闲转攻击过渡结束当帧即可出击）。

## 破土召唤（Replicate）

`MoveAbilitySummonTech`（`moveAbilitySummonTechDatas`）监听移动能力状态切换（当前构建均为 `OnExitMoveBegin`），通过 `MoveAbilitySummonSystem` 向己方添加一次性 `SupportUnitCreator`（`GetLifeTime = -1`，首帧产出即结束）：偏移随宿主根节点旋转、继承宿主等级（`DynamicMechLevel.Parent`）、`appearType` 3/4 采用固定现身时长。科技被禁用时移除监听与动作，不再产出。

## 破土强化（Strike）

`MoveAbilityAttackIntensifyTech`（`moveAbilityAttackIntensifyTechDatas`）仅作用于具备 `UndergroundMoveAbility` 的单位：

- **缩短破土**：`DoActive` 写入 `MechDataChangeFloatRate.MoveAbilityExitTimeChangeRate`（Strike 为 `-0.5`，使破土时间与 `exit_keep` 减半）。
- **破土后首击强化**：`DoActive` 为主技能挂载 `AttackCountEffectLinker`，自破土结束（`OnExitMoveEnd`）至下次潜入（`OnEnterMoveBegin`）期间有效并重置计数；每次 `PerformAttack` 计数并在 `triggerCount` 内写入 `damageChangeRateInCondition` 与 `splashRangeChange`（攻击开始当帧写入、下次攻击开始移除，`ExitFight` 亦清空）。
- **禁科技行为**：禁用时关闭链接器（仍计数但不写入加成），**但缩短破土的比率不被撤回**。非零 `attackPointChange` 显式拒绝。

## 破土沙雾（Sandstorm）

`MoveAbilityRangeItemTech`（`moveAbilityRangeItemTechDatas`）在 `OnExitMoveEnd`（含破土途中阵亡触发的退场过渡）时于单位当前位置生成己方归属的沙雾地形（范围 `rangeItemRange`、时长 `lifeTime`，下一帧起作用于双方单位，详见 [terrain.md](terrain.md#战场技能地形)）。禁科技时移除动作与监听（重新启用只恢复动作不重挂监听）。

## 隐匿单位的目标语义与战斗结束

- **索敌、射程与弹道**：不可见单位不是有效目标（但已有锁定不丢、敌人继续走近）。索敌对隐匿候选施加 `40 m` 距离惩罚并优先返回射程内最低分可见目标；除同为 `Underground` 单位外均视其超射程；弹道抵达已潜地目标时不造成伤害（但站在护盾内的射手命中护盾交点走 `PerformSingleEffect` 仅检存活而不重检可见度，可伤及盾内隐匿宿主）。
- **战斗结束**：末帧仍先跑完移动更新再调 `FightMech.ExitFight`；`MotionController.ExitFight` 停用 RVO 并对非空闲移动执行 `UndergroundMoveAbility.Clear`（强制结束地下态），最后 `FightMech.ExitFight` 恢复全部存活单位的正常可见度。

## 锚点

- 潜入/破土状态机、技能停用与 RVO 锁定：`MoveAbility.Create`、`MotionController.ChangeToMoveState`、`MotionController.ChangeToAttackState`、`MotionMoveState.ChangeToIdle`、`MotionMoveState.Update`、`MotionIdleState.Update`、`MotionIdleState.Enter`、`TransitionState.Enter`、`TransitionState.Update`、`TransitionState.Exit`、`MoveAbility.ExitMoveBegin`、`UndergroundMoveAbility.EnterMoveBegin`、`UndergroundMoveAbility.EnterMoveEnd`、`UndergroundMoveAbility.DoExitMoveBegin`、`UndergroundMoveAbility.DoExitMoveEnd`、`UndergroundMoveAbility.Update`、`UndergroundMoveAbility.IsLockTargetInRange`、`UndergroundMoveAbility.Clear`、`FightTransform.Distance2D`、`SkillManager.Deactive`、`SkillManager.Update`、`FightSkill.Update`、`FightSkill.ResetAttackData`、`FightSkill.ChangeToIdleState`、`FightSkill.StopAttack`、`SkillIdleState.Enter`、`SkillIdleState.TryStartAttack`、`SkillAttackState.Exit`、`RVOControllerFixed.Lock`、`RVOControllerFixed.Deactive`、`Agent.BufferSwitch`、`RVOAgentFixed.CalculateVelocity`
- 隐匿索敌、护盾交点与战斗结束：`ScoreRatingTargetSelector.Select`、`ScoreRatingTargetSelector.TrySelect`、`TeamScoreRatingTargetSelectJob.Execute`、`DistanceScoreCalculator.Calculate`、`SkillAttackRangeChecker.IsActorInAttackRange`、`FightActor.IsValidTarget`、`FightProjectile.Update`、`FightProjectile.CheckIsHitEnergyShield`、`DamagePerformer.Perform`、`DamagePerformer.PerformSingleEffect`、`FightCalculator.IsInEnergyShield`、`FightingState.Update`、`FightingState.Exit`、`FightMech.ExitFight`、`FightMech.OnDead`、`MotionController.ExitFight`、`SimpleFSM.ChangeState`、`MoveAbility.GameRiver.Fight.IStateTransitionBehaviour.OnTransitionEnd`
- 破土召唤、强化与沙雾科技：`MoveAbilitySummonSystem.AddMech`、`MoveAbilitySummonSystem.GetPerformAction`、`SupportUnitCreator.IsFinished`、`SupportUnitCreator.CreateMech`、`MoveAbilityAttackIntensifyProvider.DoActive`、`MoveAbilityAttackIntensifyProvider.IsAvailableMoveAbility`、`MoveAbilityAttackIntensifyProvider.EnterCondition`、`MoveAbilityAttackIntensifyProvider.ExitCondition`、`MoveAbilityAttackIntensifyProvider.DisableEffect`、`MoveAbilityAttackIntensifyProvider.EnableEffect`、`UndergroundMoveAbility.GetMoveAbilityExitTime`、`UndergroundMoveAbility.GetExitKeepTime`、`FightMech.GetDataFloatReduceRate`、`FightSkill.SetAttackCountEffectLinkerCondition`、`FightSkill.SetAttackCountEffectLinkerEnable`、`FightSkill.ExitFight`、`SkillAttackController.PerformAttack`、`AttackCountEffectLinker.TryEffect`、`AttackCountEffectLinker.AddEffect`、`AttackCountEffectLinker.RemoveEffect`、`AttackCountEffectLinker.ResetData`、`MoveAbilityRangeItemProvider.DoActive`、`MoveAbilityRangeItemProvider.DisableEffect`、`MoveAbilityRangeItemProvider.EnableEffect`、`MoveAbilityRangeItemSystem.AddMech`、`MoveAbilityRangeItemSystem.RemoveMech`、`MoveAbilityRangeItemSystem.EnableEffect`、`MoveAbilityRangeItemTech.GetItemType`、`MoveAbilityRangeItemTech.GetLifeTime`、`MoveAbilityRangeItemTech.GetRoundDuration`、`RangeItemSystem.AddItem`

## 未确立

- 范围溅射对潜地单位、移动信标驱动 Sandworm、地下持非空闲技能或地下重取新锁、护盾内锁定测距、Strike/Sandstorm 被禁科技的实机验证、终局破土是否留沙雾，以及 `MoveAbilityDynamicTech`/`BurrowTech`/`CloakMoveAbility` 均未闭环。
