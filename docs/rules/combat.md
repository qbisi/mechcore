# 战斗核心与攻击调度（Combat Core）

本规则记录战斗主循环内的随机流、攻击调度与后摇、快切/冷却、编组与齐射以及胜负终局排空；其余战斗核心子域见三篇配套规则：
- [索敌、朝向与移动目标](targeting.md)（预搜索、帧初准备、空地目标、存活回退与防御区转向）
- [弹道与连发](projectiles.md)（追踪偏移、均匀分配、起飞爬升与销毁边界）
- [伤害、防御与回复](damage_and_defense.md)（溅射树序、次生伤害、吸血、自愈、个人盾与护甲）

原生 35 模块架构见 [fight_architecture.md](fight_architecture.md)，RVO 避障见 [rvo.md](rvo.md)。

## 攻击间隔随机流与抖动

- `FightTeam.RefreshRandomData` 为每方创建独立随机流，种子为 `(round + teamIndex) * 4444`（与对局种子无关）。
- `RefreshAttackInterval` 将 `attackIntervalProperty.Value`（下限为 1 帧）除以逻辑步长截断，并在 `interval_offset > 0` 时从本方随机流抽取有符号抖动 `next_in_range(offset)`（`[1 - offset, offset - 1]` 帧，结果再下限钳制为 1 帧）。`interval_offset = 0` 的单位（Rhino、Stormcaller、Crawler、Steel Ball）不消耗随机且读数恒为合成间隔。
- **抽样与更新序**：全员按 `FightUtility.ActorComparer`（世界 `z` 升序，43-raw 容差内按 `x` 升序，可与严格坐标编号的 MCFR 身份序不同）依次抽取并每帧更新；每个攻击周期重新抽取。
- **三种特殊读数**：编组单位读取**核心槽**间隔；已无敌方存活单位时，有锁技能于次帧失锁退场并恢复无抖动合成间隔（已空闲无锁者保留已抽间隔）；战斗末帧全员读合成间隔。

## 攻击调度、后摇与快切

- **周期压缩（Fit into interval）**：每次起手先抽间隔再分别截断 `attackPoint` 与 `backswing`；若两者之和超出间隔，则前摇按 `trunc(attackPoint × interval / sum)` 缩放、后摇取余量（存为本击等待器时长，前摇中被改间隔不重算当击）。进入攻击态次帧最早开火；连发末发离手后的次帧最早起下一击。
- **数据刷新与时钟**：无初始冷却入场时 `EnterFight` 将 `attackTime` 置为新间隔立即可击；`RefreshDatas` 保留已过时间（仅当恰好等于旧间隔时改为新间隔，故间隔变长可能令已就绪时钟重新等待）。
- **后摇与同步直击**：后摇等待器期间关闭目标检查（含快切），须待等待器结束下一帧才检死目标并允许起新击；同步直击击杀后（即使无后摇）当帧保持死目标并转空闲，次帧才重搜。
- **快切与冷却**：死锁快切比较搜索前后的原始 `attackTarget`（打战场护盾时该字段为空，故换锁仍打盾时即使非快切亦可保持攻击）。冷却期不重搜，武器保留失败检查留下的目标（若为护盾则为空）；末帧冷却当即进空闲（同帧后续先发技能可见）。无独立主体的单位以 `IsAttackTargetInAttackRange` 委托运行中的先发技能；先发技能离空闲搜索换锁时不刷新缓存攻击目标。

## 编组技能、齐射与固定武器

- **普通编组（如 Wraith）**：每槽独立运行状态机；子槽仅在 `SkillGroup.IsAttacking` 为真时从空闲启动，射程较父槽多 `10 m`（`0xA00000000`）。每槽改锁均经 `ChangeLockTarget` 同步写给宿主（旧锁等于新锁不重写）；宿主移动按核心槽判定射程。攻击态子槽在所有槽皆有锁、自身共享目标且同享兄弟已起手攻击数（`GetAttackCount`，含前摇中）均更多且索敌计时到期时，若找到自由目标则放弃共享锁。
- **齐射（`IsFusillade`，如 Raiden）**：子槽仅在核心准备或攻击时启动；核心进攻击时 `FusilladeStart` 将间隔与已计时间同步给全槽；子槽等待核心同帧起手后同帧齐射，末了 `FusilladeEnd` 统一重置间隔。齐射兄弟不共享目标（无单位可分则锁敌塔）；核心在无自由目标时可抢夺兄弟已锁单位（按目标本体距离而非护盾距离判定），令兄弟丢锁重搜。
- **固定武器（Raiden，`id = 27`）**：构造为 `RotateType.Fixed` 绑定于主体，核心武器每帧同步主体朝向；子槽武器仅在自身持锁更新时复制主体（本帧转动前）朝向，且评分与射角均按各自武器朝向测算。无主体单位入攻击态未对准时待转向完成再击；已进攻击态与连发途中不受此额外拦截。

## 终局排空与退场顺序

- `FightCoreSystem.TeamUpdate` 缓存己方存活数，每帧全部模块更新后由 `FightingState.Update` 调用 `TryDstroyTower` 拆毁无存活单位（且无待现身召唤）一方的塔与建筑（仅 `DestroySelf` 扣血入死亡队列，塔的 RVO 代理留至下一排空帧 `DeadEffectSystem.Update` 才停用，因此拆塔当帧的 RVO 求解仍含该塔）。若同帧双方均清空且无在途弹道，四塔同毁。
- **次帧停战**：最多只剩一方存活后的次帧，技能不再跑状态机：持锁技能调 `ExitFight` 停攻（含连发与未完后摇）并清锁；已冷却或已空闲无锁技能不更新（保留原目标与冷却态直至最终退场）；停用的技能管理器跳过此路径，而地下 `isHoldFire` 仍更新主技能。建筑技能同理停攻清锁（若后续待现身召唤恢复双边战斗，其时钟已就绪）。
- **移动停止与终局清 Buff**：停战后非信标单位进入空闲并提交停步；最终退场按阵营依次先清存活单位 Buff 再清留存建筑 Buff（末帧弹道致死回调先于全员终局清 Buff）。

## 锚点

- 攻击间隔随机流与调度拟合：`FightTeam.RefreshRandomData`、`FightSkill.RefreshAttackInterval`、`FightSkill.GetCurrentAttackInterval`、`FightSkill.EnterFight`、`FightSkill.ExitFight`、`FightSkill.RefreshDatas`、`FightSkill.Update`、`FightSkill.CanPerformAttack`、`FightSkill.StopAttack`、`FightSkill.ResetAttackData`、`FightSkill.GetAttackPoint`、`FightUtility.DeltaTime`、`SkillData.attackDurationRandomValue`、`AttackIntervalProperty.Refresh`、`FightMech.IsTechnologyDisabled`、`SkillManager.Update`、`SkillManager.EnterHoldFire`、`SkillManager.HasPreemptiveSkill`、`SkillManager.GetRunningPreemptiveSkill`、`SkillAttackState.Update`、`SkillAttackState.TryPerformAttack`、`SkillAttackState.Exit`、`SkillAttackState.CheckAttackable`、`SkillAttackState.Finish`、`SkillAttackController.SkillAttackController`、`SkillAttackController.IsIdle`、`SkillAttackController.Update`、`SkillAttackController.PerformAttack`、`SkillAttackController.Exit`、`SkillAttackController.attackCount`、`SkillAttackController.IsEnableCheckTarget`、`SkillAttackController.AttackWaitController.IsEnableCheckTarget`、`SkillCoolingState.Update`、`SkillStateController.ChangeToIdleState`、`SkillIdleState.Exit`、`PreemptiveSkillStartAttackChecker.IsMainSkillIdleState`、`PreemptiveSkillExitIdleBehaviour.Execute`、`FightSkillBase.GameRiver.Fight.IAttacker.IsAttackTargetInAttackRange`
- 编组、齐射与固定武器：`FightSkillFactory.PrepareGroupedSkill`、`FightSkillBatch.Init`、`FightSkillBatch.IsAttackTargetInAttackRange`、`FightSkill.GetAttackRange`、`FightSkill.ChangeLockTarget`、`FightSkill.ChangeAttackTarget`、`FightSkill.SearchAttackTarget`、`FightSkill.RefreshAttackData`、`FightSkill.GetMainTransform`、`FightSkill.IsAttackTargetInAttackRange`、`FightSkill.IsActorInAttackRange`、`FightSkillBase.IsMainSearcher`、`SkillGroup.SkillGroup`、`SkillGroup.CanAttackSameTarget`、`SkillGroup.IsAttacking`、`SkillGroup.IsCoreSkill`、`GroupedSkillAttackBehaviour.Update`、`GroupedSkillAttackBehaviour.OnStartAttack`、`GroupedSkillAttackBehaviour.CanStartAttackCheck`、`GroupedSkillFusilladeBehaviour.CanStartAttackCheck`、`GroupedSkillFusilladeBehaviour.CanPerformAttack`、`GroupedSkillFusilladeBehaviour.FusilladeStart`、`GroupedSkillFusilladeBehaviour.FusilladeEnd`、`GroupedSkillFusilladeNormal.OnStartPerformAttack`、`SkillAttackableChecker.Check`、`SkillAttackableChecker.TrySearchGroupSkillLockTarget`、`SkillSearchTargetController.SearchTargetShield`、`FightWeapon.FightWeapon`、`FightWeapon.RotateTo`、`FightWeapon.CanRotate`、`RotationLimitFightTransform`、`ProjectileMultiAttackPerformer.IsEnableCheckTarget`
- 终局拆塔、排空与退场：`FightCoreSystem.TeamUpdate`、`FightCoreSystem.TryDstroyTower`、`FightCoreSystem.IsStepFinish`、`FightingState.Update`、`DeadEffectSystem.Update`、`DeadEffectSystem.OnActorDead`、`FightController.AddModules`、`RVOSimulatorFixed.DoFixedUpdate`、`FightActor.DestroySelf`、`FightConstruction.DestroySelf`、`FightActor.ReduceLife`、`FightActor.IsAlive`、`FightCrystal.OnDead`、`FightCrystal.Deactive`、`FightTeamController.OnTowerDestoryed`、`RVOControllerFixed.Deactive`、`FightMech.Update`、`FightMech.OnDead`、`FightMech.ExitFight`、`MotionController.ExitFight`、`GroupManager.OnFightStart`、`GroupManager.OnExitFight`、`FightTeam.ExitFight`、`FightPrepareState.Enter`、`FightTeam.PrepareActors`、`FightUtility.ActorComparer`

## 未确立

- 单成员多技能消费随机流的完整顺序、除首入攻击外技能状态机的全部边角分支、编组重分配中字典遍历序与城墙重分配、非打击类齐射、固定武器复制父朝向的精确调用点、终局各模块混合事件细序，以及 `TeamUpdate` 对存活塔的逐帧更新均尚未全部闭环。
