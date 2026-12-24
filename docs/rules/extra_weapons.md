# 额外武器（Extra Weapons）

本规则记录 `TechnologyGroupData.extraWeaponTechnologies` 为单位在主技能之外附加的额外技能（含普通额外武器、编组/并组额外武器、命中地形、扩散波、对盾弹药、副武器以及先发与支援技能）。目录提取形态见 [`units.*.extra_weapons`](../spec/simulation/unit-rules.md#通用战斗字段)，禁科技时的通用行为见 [technology_effects.md](technology_effects.md#科技禁用switched-off)。

## 技能槽位、更新序与主技能差异

- **添加与分组**：`ExtraSkillProvider.AddEffect` 经 `ExtraSkillSystem.AddMech` 与 `SkillManager.AddSkill` 添加技能。独立武器行按每 `weaponCountPerSkill` 门武器生成一个技能；编组行由 `FightSkillFactory.PrepareGroupedSkill` 建组（主技能无组时自建组并以主技能为 `ParentSkill`，如 Energy Diffraction / Multi Control；仅单技能且主技能无组时不建组，如 Gun-launched Missile；主技能已有组时并入主组，如 Matrix Bombardment / Fork）；其余行生成一个驱动全部武器的技能（如 Incendiary Bomb）。
- **槽位与更新顺序**：`FightMech.GetSkills()` 中主技能（或其组内各槽）居前，额外技能按添加顺序随后。`SkillManager.Update` 按 `SortSkills` 维护的**技能 ID 升序**更新全部技能（同行多技能保持武器顺序），移动控制器在所有技能之后更新；开战首间隔按该序抽取。正在攻击的主技能在自身更新中即抽取下次间隔并立即释放到期攻击，早于更高 ID 的额外技能。
- **与主技能的核心差异**（`FightSkill.Init` 置 `isMainSkill = false`）：
  1. **实时索敌**：使用普通 `SkillSearchTargetController`（`PrepareSearch` 为空），每次更新直接 `Select` 按实时位置评分（候选数 ≥ 51 时并行评分，结果一致）；射界仅在原最小角 `!= 0` 且最大角 `!= 360°`（`FPoint` 相等）时才按攻击角外扩。
  2. **攻击角与锁归属**：攻击角取行自身配置（未设则全周 `360°`）；非主搜索器（`IsMainSearcher` 为假），不向单位写入 `lockTarget`。
  3. **移动接管**：主搜索器无锁且本技能不属于 `SkillGroup` 时，`SearchLockTarget` 将本技能设为移动攻击者（`SetAttacker`）；主技能下次索敌无条件夺回。接管期间 `AutoMoveBehaviour` 按该技能状态在空闲/攻击/追击间切换：进攻击立即 `StopMove`，攻击态朝实际攻击目标（含挡路建筑）转向，移动态武器朝攻击目标（目标已死则回退锁目标）或移动方向转向。
  4. **独立开火与弹道爬升**：空闲态满足 `CanStartAttack` 且未停火即开火，不等待移动状态；所有非主技能弹道创建时均强制附带按完整 `FPoint` 射程缩放的预飞爬升（首帧悬停，次帧起飞向目标）。战斗结束时同步清空目标。

## 武器变换与受限射界

- **独立武器变换**：带射界限制、独立武器行或副武器行拥有独立 `RotationLimitFightTransform`（挂于 `weaponMountNode`，如底盘或炮塔），战前处于静息角（挂载朝向 + 默认角），技能更新后以 `extraWeaponRotateSpeed` 朝锁目标转向并钳制在相对本帧转向前的静息射界内。
- **钳制与零方向**：与目标水平重合时零方向不旋转，但受限变换仍钳制到合法射界；超出归一区间时取排除缺口较近的端点（等距取下限），不依赖默认角是否居中。零宽射界除副武器为自由旋转（`Free`）外均为固定（`Fixed`，每持有锁帧调用 `RefreshRotation` 同步挂载朝向）；全周射界为自由旋转。无射界且非独立/副武器的行直接沿挂载点朝向索敌与判定。
- **射界边缘重搜**：目标在射程内但超出攻击角时，若武器已抵射界边缘（`IsWeaponInAttackAngle` 置 `isMissing`）且索敌计时耗尽（攻击态同样递减计时，离开空闲态重置为 10），`CheckWhenLoseTarget` 触发重搜以换取射界内新目标。

## 数值、射程与修正触达

- **射程与最小射程**：置 `useMainSkillRange` 或 `ParentSkill` 为主技能的行取“主技能当前射程 + 本行射程”（继承主技能射程修正）；其余行取本行射程经自身 `DataSet` 修正（含雾/沙雾倍率，不含普通 Buff 射程；近战不吃射程修正）。攻击态目标进入本技能自身最小射程时立即触发重搜；按自身射程检测挡路建筑与护盾。
- **伤害与水晶过滤**：`damageRate == 0` 时按单位等级查本行 `damage` 表（超界取末项，空表则无伤害且不产生命中与击杀经验分摊）。零伤害且不改对盾伤的技能（如 Incendiary Bomb / Sticky Oil Bomb）通过 `IsTowerAttackable` 跳过塔、拦截器及挡路防御墙（但普通建筑炮台仍可作为锁目标）。
- **修正触达**（`SkillDataModifier.AvaliableCheck`）：额外技能接受显式指定其 ID 的源、自身科技许可源、标记 `IsExtraSkillEffect` 的源（装备/能量塔技能），以及当 `damageRate > 0` 时所有标记 `IsMainSkillEffect` 的源（军官、蓝图、单位科技）。带 `damageRate > 0` 的技能同样参与单位击杀计数（`AddKillCount` 逐技能维护，仅在自身 `ExitFight` 清零），其间隔与溅射亦按 `DataSet` 组合；独立无 `damageRate` 技能仅吃触达它的修正。

## 编组光束、控制光束与并入主组

- **独立编组（Energy Diffraction / Multi Control）**：主技能无组时四条额外光束自建 `SkillGroup` 挂为主技能子槽（首槽达射程自启，其余三槽随组内攻击启动并分摊目标；均不接管移动；首槽共享锁时同样让位给攻击次数更少的同组槽）。两者均通过 `allWeaponReduceDamageRate`（`-0.83`）分别写入主技能与每条额外光束的 `DamageReduceRateBase`（EMP 禁用仅移除主技能该项，正在前摇中的被禁控制光束以自身减伤打完当前一击后结束攻击）。Multi Control 允许同目标叠加（`canAttackSameTarget`），每条光束独立计预热与控制进度。
- **并入主组（Matrix Bombardment / Fork）**：主技能已有 `SkillGroup` 时额外槽直接并入同一组，共用组内分摊与主技能伤害，各自保留本行增量射程、攻击角（未设则全周）、独立首间隔与弹道爬升，且不向单位写入主锁。

## 命中地形、扩散波与对盾弹药

- **火（Incendiary Bomb）**：`AddEffect` 将本行溅射与首个 `fireLifeTime > 0` 写入单位 `DataSet`（多条产火行累加，如 Vulcan 双火弹叠成 36 m / 24 s），`GroundFireController.GetFireMech` 首次请求时缓存。召唤物阵亡先清单位修正，若死后滞空弹才首次建火则生成 0 半径/0 时长空火并保留一帧。
- **油污与烟雾（Sticky Oil Bomb / Smoke Bomb）**：命中先通过 `BuffSystem.AddBuff` 对受击单位施加 `buffID`（油污刷新保留首次施加者为源），再按本行溅射半径生成无时限单回合地形（油遇火按本行 `fireLifeTime` 转火；雾由 `FogController` 周期减射程）。
- **扩散波（Disintegration）**：带 `useSelfSplash` 与 `isDiffusion`。自溅射射程检查豁免潜地/隐身等不可见性（保留锁即可启动攻击），前摇期间不因目标阵亡中断，且忽略装备修正（`ignoreEquipmentEffect`）。攻击判定后以释放瞬间自身位置为中心启动 `GRTimer`（与召唤延迟共享注册序全局定时器，回调内新建定时器当帧即更新）：每 `diffusionInteval`（10 帧）外扩 `diffusionSpeed`（30 m）至上限（280 m），仅命中尚未被本波击中过的敌方目标（自身死亡后仅空扩不伤人；被敌方战场护盾覆盖者跳过且不计已中，后续每步继续重测）。命中施加减速并经 `IBEC_ChangeCurrentLife` 一次性扣除 `trunc(currentLife × rate)`（无源直扣、不受增伤倍率影响，重复续期再次扣血但沿用原 Buff 源）。
- **对盾弹药（Electromagnetic Barrage）**：`energyShieldDamage >= 0` 时（`IsChangeHitEnergyShieldDamage`），命中战场护盾或非空个人护盾改用该固定对盾伤；零伤害且具对盾伤的技能搜到无盾覆盖的建筑时会剔除全部无盾建筑重搜。连发期间目标阵亡仍持续朝原落点倾泻余弹直至全敌清空（当帧击杀者本帧末才移出）。

## 副武器（Side Arm）

`WeaponMode.SideArm`（Dual Wield）在 `EnterFight` 绑定至主技能（`SetSideArmSkill`），共享主技能射程且永不自动装填：

- **轮流开火**：主技能起击置轮次给副武器并等待 `floor(sideArmFireDelay / dt)`（4 帧，由主技能 `Update` 递减）；副武器起击交回轮次。双方均受 `CanFireByTakeTurns` 约束（高 ID 副武器归还轮次后，空闲主技能须等下一帧更新再起攻）。
- **让回轮次**：空闲/冷却态先搜锁，再用**上一次攻击目标**检测 `TrySideArmResetFireMark`（随后才刷新攻击目标，故刚塌的挡路墙可触发让回）；测试锁目标时按**本体**距离与角度（`IsActorInAttackArea`），前置护盾不扩大本体射程。禁用、冷却、装填、锁定、无活锁、等待结束但目标出界、前摇失败或攻击结束均交回轮次。
- **围绕主锁索敌**：以主技能当前锁（无锁则用 `prevLockTargetForSideArm`）为锚，优先保留距锚点边到边 ≤ `sideArmSearchRange`（40 m）且在攻击区内的现有活锁；否则在同空间域敌方目标（含四叉树中的塔，不含独立建筑集；仍经 `AttackTargetFilter` 过滤挡路墙）中按评分择优，无则回退锚点本身。主技能失锁时直接接管副武器的活锁（`TrySetSideArmTargetAsMainTarget`）。

## 先发与支援额外技能

- **范围先发（`FightAroundSkill`，Whirlwind）**：非永久先发。启动需满足：无先发运行、主技能空闲（目标未入区）或首轮已打完且处于两击间隙（连发未完不算空闲）、自身目标入区，且四叉树检索范围内敌方存活有效目标边到边数 ≥ `targetNumCondition`。启动即锁定主技能并接管移动，以自身为中心溅射（前摇期间 `IsSelfSplash` 关闭目标有效性检查），打完一击即回空闲并归还主技能。
- **残血先发（`FightRocketPunchSkill`，Rocket Punch）**：非永久先发，复用上述先发条件，另检查已发次数 `< triggerCount`（2 次）且 `life / maxLife <= lifePercentCondition[k]`（0.85 / 0.55）。
- **永久先发自爆（`FightExplosionSkill`，Scorching Charge）**：开战锁定；`PreemptiveSkillController.Update` 在每帧全技能后、移动前检查 `life / maxLife <= 0.5`，触发即永久锁定主技能、自身加无敌与移速 Buff（火焰仍可灼烧）、接管移动（覆盖移动信标）并成为主搜索器。近战一击调用 `SuicideEffect` 自杀；`EnterFight`（行军单位于 `OnTravelFinished`）向 `DeadEffectSystem` 注册亡语爆炸，按自杀前血量 × 倍率波及敌我（按原部署阵营计伤）并按当前阵营遗留地面火；核心暂停（`ExitFight`）或 `OnDead` 延迟级联死亡会注销爆炸与遗留火；禁科技时既不触发也不爆炸留火。
- **支援门控技能（`FightSupportSkill`，Spider Mine）**：非永久先发。待产批次到期且主技能空闲（且有任意距离活锁）时锁定主技能（若主技能忙碌则先锁死生产线待机）；进入前摇时仅重搜锁目标而保留旧攻击目标与护盾缓存（离开空闲带清目标或入锁才清缓存；缓存本体死后只要锁活仍维持攻击，攻击角在无本体时回退锁目标）。完成空击后归还主技能。生产线随 `SupportUnitSystem` 在全员更新后按偏移与宿主等级产出，宿主 `OnDead` 注销产线（同帧此前已到期批次仍产出）。

## 锚点

- 添加、排序与主副差异：`ExtraWeaponTech`、`ExtraSkillProvider.AddEffect`、`ExtraSkillSystem.AddMech`、`SkillManager.AddSkill`、`SkillManager.Update`、`SkillManager.SortSkills`、`FightSkill.EnableUseMainSkillRange`、`FightSkill.Init`、`FightSkill.ChangeLockTarget`、`FightSkillBase.IsMainSearcher`、`SkillSearchTargetController.PrepareSearch`、`MainSkillSearchTargetController.PrepareSearch`、`SkillSearchTargetController.PerformNormalSkillSearch`、`SkillSearchTargetController.TrySearchAliveTarget`、`SkillIdleState.Update`、`ProjectileSystem.Create`、`FightProjectile.IsFlying`
- 移动接管与转向：`FightSkill.SearchLockTarget`、`FightSkillBase.IsMainTargetProvider`、`FightSkillBase.IsLockTargetAvaliable`、`FightMech.SetAttacker`、`FightMech.SetMotionAttackerAfterSkill`、`AutoMoveBehaviour.IsIdle`、`AutoMoveBehaviour.IsActive`、`MotionAttackState.Update`、`MotionAttackState.AttackRotate`、`MotionIdleState.Update`、`MotionMoveState.Update`、`MotionMoveState.NormalRotate`、`MotionController.CalculateTargetDirection`、`MotionController.RotateWeaponTo`、`FightSkill.RotateWeaponTo`
- 武器射界与边缘重搜：`RotationLimitFightTransform.CalculateRotationRange`、`RotationLimitFightTransform.RotateTo`、`RotationLimitFightTransform.RefreshRotation`、`FightUtility.ClmapRotation`、`FightWeapon.RotateTo`、`FightTransform.RotateTo`、`ScoreRatingTargetSelector.Selector.CalculateRotationData`、`ScoreRatingTargetSelector.CalculateScore`、`SkillAttackableChecker.Check`、`SkillAttackableChecker.CheckWhenLoseTarget`、`SkillAttackAngleChecker.IsActorInAttackAngle`、`SkillAttackAngleChecker.IsWeaponInAttackAngle`、`SearchTargetController.CanStartSearch`、`SearchTargetController.ResetSearchTargetTime`、`SkillAttackState.Update`、`SkillIdleState.Exit`
- 数值、水晶过滤与修正触达：`FightSkill.GetAttackRange`、`AttackRangeProperty.GetAttackRange`、`AttackRangeProperty.RegisterDataChangeEvent`、`AttackRangeProperty.Refresh`、`BuffManager.GetAttackRangeAddValue`、`BuffManager.GetAttackRangeReduceValue`、`BuffManager.GetExtraAttackRangeAddValue`、`SkillData.GetDamage`、`FightSkill.IsTowerAttackable`、`AttackTargetFilter.Check`、`AttackTargetFilter.GameRiver.Fight.IFightActorVisitor.Visit`、`WallConstructionTargetChecker.CheckWallConstruction`、`FightMech.AddKillCount`、`FightSkill.ExitFight`、`DamageCalculator.Clear`、`SkillDataModifier.AddData`、`SkillDataModifier.AvaliableCheck`、`OfficerData.IsMainSkillEffect`、`TechnologyData.IsMainSkillEffect`、`OfficerData.IsExtraSkillEffect`、`TechnologyData.IsExtraSkillEffect`、`EquipmentData.IsExtraSkillEffect`、`EnergyTowerSkillData.IsExtraSkillEffect`、`DamageProperty.CalculateDamage`
- 编组、并组与全局减伤：`FightSkillFactory.Create`、`FightSkillFactory.PrepareGroupedSkill`、`FightSkillBatch.GetAttackRange`、`SkillAttackableChecker.TrySearchGroupSkillLockTarget`、`ExtraSkillProvider.EnableEffect`、`ExtraSkillProvider.DisableEffect`、`ExtraSkillProvider.DisableSkill`、`IExtraSkill.GetReduceDamageRateBase`、`ExtraWeaponTech.GetReduceDamageRateBase`、`DamageProperty.Refresh`、`DamageProperty.RegisterDataChangeEvent`、`DamageCalculator.GetNormalDamage`、`LaserDamageCalculator.GetNormalDamage`、`LaserDamageCalculator.GetAttackDamage`、`SkillAttackState.CheckAttackable`、`SkillAttackController.IsIdle`
- 地形、扩散波与对盾弹药：`ExtraSkillProvider.PerformHitEffect`、`ExtraWeaponTechnologyData.GetFireLifeTime`、`MechDataModifer.AddData`、`GroundFireController.GetFireMech`、`RangeItemSystem.AddItem`、`RangeItemSystem.DoAddItem`、`RangeItemSystem.GetRepeatItem`、`SummonSystem.RemoveMech`、`FightController.DestroyMech`、`FightEffectSystem.ClearEffect`、`IBuffDataSource.GetBuffData`、`BuffSystem.AddBuff`、`IExtraSkill.GetRangeItemType`、`IRangeItemProvider.GetLifeTime`、`IFireProvider.GetFireLifeTime`、`BuffItemController.PerformItemEffect`、`Buff.Reset`、`IBuffData.IsSummoning`、`DamagePerformer.Perform`、`DamagePerformer.PerformDiffusionRangeEffect`、`DamagePerformer.DiffusionIntevalCallBack`、`DamagePerformer.DiffusionCompleteCallBack`、`DamagePerformer.PrepareRangeTargetsInDiffusion`、`DamagePerformer.ProcessAdvancedEnergyShieldEffect`、`DamagePerformer.PerformHitAdvancedEndergyShieldEffect`、`DamagePerformer.CalculateHitEnergyShieldDamage`、`DamagePerformer.PerformHitTargetEffect`、`ExtraWeaponTech.IsChangeHitEnergyShieldDamage`、`ExtraWeaponTech.ChangeHitEnergyShieldDamage`、`GRTimerManager.Update`、`GRTimerManager.AddTimer`、`GRTimer.Init`、`GRTimer.Update`、`SummonSystem.CreateMechDelay`、`SkillDamageProvider.GetTargetType`、`BuffManager.AddBuff`、`Buff.ReEnableDisposableEffect`、`IBEC_ChangeCurrentLife.Enter`、`IBEC_ChangeCurrentLife.ReEnableDisposableEffect`、`IBEC_ChangeCurrentLife.Perform`、`SkillAttackRangeChecker.IsActorInAttackRange`、`SkillAttackRangeChecker.IsAttackTargetInAttackRange`、`NormalAttackPerformer.IsEnableCheckTarget`、`NormalAttackPerformer.IsInterruptedByInvalidTarget`
- 副武器：`FightSkill.NeedRefreshSideArmTarget`、`ISkillData.GetSideArmSearchRange`、`SideArmSearchTargetController.PerformNormalSkillSearch`、`RangeTargetCalculator.CalculateRangeActorsInternal`、`FightTransform.Distance2D`、`SkillIdleState.TryPerform`、`FightSkill.TrySideArmResetFireMark`、`FightSkill.SearchAttackTarget`
- 先发、自爆与支援技能：`FightAroundSkill.CreateStartAttackChecker`、`FightAroundSkill.StartForObject`、`AroundSkillStartAttackChecker.Check`、`AroundSkillExitAttack.Execute`、`PreemptiveSkillStartAttackChecker.Check`、`PreemptiveSkillStartAttackChecker.IsMainSkillIdleState`、`FightUtility.CalculateDistance3D`、`PreemptiveSkillExitIdleBehaviour.Execute`、`PreemptiveSkillEnterIdleBehaviour.Execute`、`PreemptiveSkillController.SetPreemptiveSkill`、`PreemptiveSkillController.RemovePreemptiveSkill`、`PreemptiveSkillController.Update`、`PreemptiveSkillController.GetActiveTransitionDuration`、`PermanentPreemptiveActiveConditionLifeController.CheckCanActive`、`SkillManager.ActivePermanentPreemptiveSkill`、`SkillLockState.Enter`、`SkillLockState.Exit`、`SkillDamageProvider.CalculateDamagePosition`、`DamageProperty.RefreshBaseDamage`、`FightSkill.OnPermanentPreemptiveSkillActive`、`FightExplosionSkill.OnPermanentPreemptiveSkillActive`、`FightMech.GetMainSearcherSkill`、`FightExplosionSkill.EnterFight`、`FightExplosionSkill.OnTravelFinished`、`FightExplosionSkill.OnOwnerDead`、`FightExplosionSkill.ExitFight`、`FightExplosionSkill.GetAttackEffect`、`DeadEffectSystem.RemoveMech`、`DeadEffectSystem.Update`、`DeadEffectController.RemoveMech`、`SuicideEffect.Perform`、`DeadExplosiveController.PerformDeadEffect`、`DeadExplosiveDamageProvider.GetDamage`、`DeadExplosiveDamageProvider.GetSplashRange`、`DeadExplosiveDamageProvider.GetTeamController`、`DeadExplosiveDamageProvider.GetEffectTargetType`、`DeadExplosiveDamageProvider.GetMainTarget`、`FightSupportSkill.CreateStartAttackChecker`、`FightSupportSkill.Init`、`FightSupportSkill.Enable`、`FightSupportSkill.Destroy`、`SupportSkillStartAttackChecker.Check`、`SkillStartAttackChecker.Check`、`FightSkill.CanStartAttack`、`SkillIdleState.TryStartAttack`、`FightSkill.CheckAttackable`、`SkillPrepareState.Update`、`SkillAttackState.TryPerformAttack`、`SkillAttackAngleChecker.IsAttackTargetInAttackAngle`、`SupportUnitCreator.PreCalculate`、`SupportUnitCreator.Update`、`SupportUnitCreator.CreateMech`、`SupportSkillData.PreProcess`、`FightMech.OnDead`、`FightEffectSystem.DeactiveEffect`、`SupportUnitSystem.RemoveSkillOwner`、`TeamSupportUnitManager.RemoveCreator`

## 未确立

- 额外技能跨多帧主导移动与带主体非批武器单位的转向、批武器首枪在额外技能接管后立启时机差异（Mountain 提前 4 帧）、有伤害扩散波与主目标护盾记录、无敌态对非火击中的免疫、范围先发 `preemptiveInterval`、支援产线被主技能阻塞锁死分支，以及其余未支持额外武器与修正通道均按名拒绝或仅从构建读出未实机覆盖。
