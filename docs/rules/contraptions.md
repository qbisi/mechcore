# 战场装置（Contraptions）

本规则涵盖三类可释放战场装置——拦截装置（`InterceptSystem`）、哨兵导弹（`MineSystem`）与战场护盾（`AdvancedEnergyShieldSystem`，含空投护盾与单位随身 Barrier）——的回合限额、战斗内机制、军官加成与跨回合留存。配置表位于 [`catalogs/maps.json`](../../catalogs/README.md)（`contraptions`）。

## 回合限额与跨回合留存

- **每回合 8 次**：`ContraptionManager` 初始 `BuyCount = 8`，每回合部署期将 `RemainCount` 恢复为 `BuyCount`（释放装置或建筑各消耗 1 次，撤销返还；仅军官 `contraptionBuyCount` 可改上限，标准 1v1 无此军官）。
- **跨回合留存**：护盾存留至战斗中被打碎；拦截装置作为己方 `FightCrystal` 存留至被击毁（败方终局拆塔/拆建筑**不**拆拦截装置）；导弹触发发射一次即消耗，未触发则留至下回合。

## 拦截装置

- 作为己方普通 `FightCrystal`（非 `FightConstruction`）生成，对**双方**（含己方）均为 RVO 阻挡障碍；被击毁时攻击者按普通单位语义重搜（而非像城墙直接中止攻击）。
- **射程与拦截**：可拦截（`canBeIntercept`）且非爬升期的敌方弹道在每次移动后进入 `[radiusRangeMin, radiusRangeMax)`（3D 测距）即加入拦截候选。`InterceptSystem` 在 `ProjectileSystem` 之后更新：空闲时锁定最近且“已有锁定攻击力不足以覆盖其生命”的弹道，从己方随机流抽命中（`Next(1000)`，即使 100% 也消耗随机），经 `prepareTime` 扣除弹道生命（归零立即拦截移除）后重置（单次锁定+拦截 3 帧）。先发单位拦截器在准备期锁定主武器，回空闲时调用主武器 `ChangeToIdleState` 清空目标。
- **衰减与回复**：初始攻击力 `attackNum`，每击减 `trunc(attackNum × decline)` 至下限 `trunc(attackNum × lowerLimit)`；空闲无目标经 `coolingTime` 后每 `riseInterval` 回复 `trunc(attackNum × rise)`，新锁即中断冷却。阵亡当帧仍完成拦截更新（含消耗随机流），下帧起停用。

## 哨兵导弹

- `FightLandMine` 不是建筑，不可被选中且不占碰撞。`MineSystem` 在 `FightCoreSystem` 之前按**后放先检**更新：用 `2 × triggerRange` 方形查敌方四叉树（不重检存活，刚被空投砸死尚未出队的单位仍可触发），选边到心最近（`< range`、可见度低于 `Stealth`）的敌方空/地单位或非塔建筑，发射 1 枚无主弹道即消耗。
- **弹道与命中**：从站位正上方 `mineFlyHeight`（60 m）起飞，可被拦截；不穿盾（`CanCrossAdvancedEnergyShield = false`，出发点在敌盾内则豁免，抵达当帧新落下的空投盾亦可沿 `moveDirection` 反推表面拦截）。命中造成伤害与 `damageRange` 溅射，并对存活受击单位施加 divide 0 减速 Buff；击杀经验归导弹方共享池。

## 战场护盾与随身护盾

- **球体覆盖**：护盾为地面球体（初始按 `CompareEnergyShield` 依 `x`、`z`、`energy`、`radius` 排序；侧翼行军单位随身盾排在己方固定盾之后）。3D 严格内含检测使用原生 `FVector3.SqrMagnitude` + `SqrtFastest` + `FPoint.op_LessThan`（距离平方溢出变负致 `NaN` 时判定为不在盾内）。
- **命中拦截**：不穿盾的弹道（跳过创建时已身处其中的盾，撞盾面外推 0.5 m 移除；若射手身处盾内但枪口在盾外撞盾则走 `PerformSingleEffect` 直伤盾内宿主而不耗盾能）、近战/激光打击（盾内发起者豁免）、以及落在盾外的范围溅射均由护盾吸收（溢伤不穿透；穿盾技能如 Crawler/Rhino 直接忽略护盾）。技能查询护盾时同样受最小射程约束；不穿盾技能叠加 `extraShieldAttackRange`（如 Scorching Charge `+5 m`）；冷却丢锁但保留护盾攻击目标时沿盾心到施放者连线测盾面距离。
- **随身护盾（Barrier 装备/科技）**：随宿主移动，同源按优先级竞争（装备 `1` 覆盖科技 `0`，被覆盖的科技遭 EMP 禁用不影响装备盾）。宿主阵亡时当帧在途弹道仍可击盾，随后死亡效果停用并清零能量（留在场上不写 `shield_destroyed`）；能量耗尽亦仅停用不销毁。宿主转阵营时护盾原属阵营不变，仅活跃列表归属迁至新阵营末尾；科技盾遭 EMP 禁用后保留剩余能量，解禁后追加到己方活跃盾末尾。

## 军官加成

- Advanced Shield Device（`energy_shield_rate = +0.4`）与 Advanced Missile Device（`land_mine_rate = +2`）写入己方对应装置（先放/后放均生效，多份累加），按 `trunc(base × (1 + rate))` 计算（如 40000 盾变 55999，5000 导弹变 15000）。

## 锚点

- 装置限额与军官加成：`ContraptionManager.ContraptionManager`、`ContraptionManager.BuyCount`、`ContraptionManager.RemainCount`、`ContraptionManager.IsReadyToRelease`、`ContraptionManager.CanRelease`、`ContraptionManager.ReduceContraptionCount`、`ContraptionManager.AddContraptionCount`、`ContraptionManager.ChangeBuyCount`、`ContraptionManager.ChangEnergyShieldValue`、`ContraptionManager.ChangeLandMineValue`、`ContraptionSystem.OnEnterDeployment`、`PAP_ReleaseContraption.Perform`、`PAP_ReleaseConstruction.Perform`、`SystemOfficerController.ChangeContraptionBuyCount`、`SystemOfficerController.ChangeConstraptionEnergyShield`、`SystemOfficerController.ChangeConstraptionLandMine`、`OfficerData.contraptionBuyCount`、`EnergyShieldContraption.ChangeEnergy`、`EnergyShieldContraption.GetAdvancedEnergyShieldValue`、`EnergyShieldContraption.GetAdvancedEnergyShieldRadius`、`LandMineContraption.ChangeDamage`、`LandMineContraption.GetDamage`、`CRC_EnergyShield.Perform`、`CRC_Interceptor.Perform`、`CRC_Mine.Perform`
- 拦截装置机制：`InterceptSystem.DoCreateFightInterceptor`、`FightController.CreateFightBuilding`、`FightController.CreateFightConstruction`、`InterceptContraption.GetBuildingData`、`FightInterceptor.Building`、`FightInterceptor.OnDestroy`、`SkillAttackState.CheckAttackable`、`FightSkill.CheckAttackable`、`FightProjectile.Update`、`FightProjectile.GetCanIntercept`、`FightProjectile.ReduceLife`、`ProjectileController.UpdateIsInInterceptSources`、`ProjectileController.GetInInterceptSources`、`InterceptEffectBase.Init`、`InterceptEffectBase.Update`、`InterceptEffectBase.GetTarget`、`InterceptEffectBase.GetAllAttackNum`、`InterceptEffectBase.EnterPrepare`、`InterceptEffectBase.TryAttack`、`InterceptEffectBase.DropAtk`、`InterceptEffectBase.RecorveAtk`、`InterceptEffectBase.UpdateForIdleCooling`、`InterceptEffectBase.IsInSourceRange`、`InterceptEffectBase.AddProjectileController`、`InterceptEffectBase.RemoveProjectileController`、`GRRandom.IsProbabilityPass`
- 导弹触发与飞行：`MineSystem.Create`、`MineSystem.ActiveMine`、`TeamMineManager.Update`、`TeamMineManager.TryActiveMine`、`TeamMineManager.GetNearestTarget`、`FightLandMine.GetTriggerRange`、`FightLandMine.IsLockTarget`、`FightLandMine.GetEffectTargetType`、`FightLandMine.CanAttackConstruction`、`FightLandMine.DispatchHitDamageEvent`、`ProjectileSystem.Create`、`Config.mineFlyHeight`、`IFightSetting.GetMineFlyHeight`、`FightQuadtree.Query`、`RectRange.Overlaps`、`FightUtility.CalculateDistance2D`、`FightCrystal.IsTower`、`BuffSystem.AddBuff`、`FightController.AddModules`
- 战场护盾与随身 Barrier：`AdvancedEnergyShieldSystem.Create`、`AdvancedEnergyShieldSystem.Destroy`、`AdvancedEnergyShieldSystem.OnActorChangeTeam`、`AdvancedEnergyShieldSystem.DeactiveEnergyShield`、`AdvancedEnergyShieldSystem.ActiveEnergyShield`、`GroupAdvancedEnergyShieldManager.Update`、`GroupAdvancedEnergyShieldManager.AddTemporary`、`GroupAdvancedEnergyShieldManager.RemoveTemporary`、`FightEnergyShield.Active`、`FightEnergyShield.Deactive`、`FightEnergyShield.ReduceEnergy`、`FightEnergyShield.GetTeamController`、`FightCalculator.IsInEnergyShield`、`FightCalculator.IsActorInEnergyShield`、`FVector3.SqrMagnitude`、`FPCSMath.SqrtFastest`、`FPoint.op_LessThan`、`FightProjectile.CheckIsHitEnergyShield`、`ProjectileController.IsProjectileHitEnergyShield`、`FightUtility.GetAttackPositionOnEnergyShieldOuter`、`FightUtility.CalculatePointOnCricle`、`DamagePerformer.Perform`、`DamagePerformer.PerformSingleEffect`、`DamagePerformer.PerformRangeEffect`、`DamagePerformer.ProcessAdvancedEnergyShieldEffect`、`DamagePerformer.PerformHitAdvancedEndergyShieldEffect`、`DamageEffect.Perform`、`FightSkill.GetTargetEnergyShield`、`FightSkill.IsActorProtectedByEnergyShield`、`FightSkill.IsInAttackRange`、`FightSkill.GetMinAttackRange`、`FightSkill.IsTowerAttackable`、`SkillData.extraShieldAttackRange`、`SkillSearchTargetController.SearchTargetShield`、`SkillAttackRangeChecker.IsAttackTargetInAttackRange`、`SkillAttackRangeChecker.IsActorInAttackRange`、`AdvancedEnergyShieldProvider.DisableEffect`、`AdvancedEnergyShieldProvider.EnableEffect`、`AdvancedEnergyShieldProvider.DoDeactive`、`AdvancedEnergyShieldEquipment.GetRadius`、`AdvancedEnergyShieldEquipment.GetShieldValue`、`AdvancedEnergyShieldTech.GetRadius`、`AdvancedEnergyShieldTech.GetShieldValue`、`AdvancedEnergyShieldTechData.radius`、`AdvancedEnergyShieldTechData.shieldValues`、`TechnologyData.GetLevelValue`、`EnergyShieldBehaviour.IsAvaliable`、`AdvancedEnergyShieldController.Disable`、`AdvancedEnergyShieldController.Enable`、`SingleEffectProvider.IsAvaliableEffect`、`EffectProvider.EnableCheck`、`FightEffectSystem.DeactiveEffect`

## 未确立

- 爬升期弹道不被拦截、单方双拦截装置更新序、倒塔减益对拦截装置、非 100% 命中率拦截器、导弹飞盾更多分支、带溅射直击/光束打盾外推落点、盾内生成/连穿双盾的单位弹道、导弹 60 m 私有常量及 `TeamMineManager.Remove`/`ClearLandMine` 调用链、单回合达 8 次上限与建筑混放均尚未有专项实机夹具。
