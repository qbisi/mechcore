# 控制光束（Control Beam）

控制光束（`FightControllBeamSkill`，代表单位 Hacker 主技能）可将敌方单位转化为己方阵营，对不可转化目标则造成削减后的常规伤害。热身参数 `warmup_attack_count` 与 `warmup_damage_multiplier` 位于 `catalogs/units.json`（`units.hacker.attack.path`）。

## 命中分支与伤害计算

- **两类效果**：对未被免疫装备保护的机甲执行转化（`ControllEffect`）；对佩戴 `IgnoreControllerBeam` 装备（如 Anti-Interference Module）、建筑或护盾则执行伤害效果（`DamageEffect`）。
- **热身伤害**：`ControlBeamDamageCalculator.GetAttackDamage` 在攻击计数（从 0 起）未达 `warmup_attack_count` 前将伤害乘以 `warmup_damage_multiplier`（`FPoint` 乘积向下取整且至少为 `1`；Multi Control 先乘 `-0.83` 再乘热身倍率）。伤害分支再乘 `DAMAGE_MODIFIER`（`0.3`，向下取整，结果为 0 时不产生伤害事件），按当前实际攻击目标（如前摇新挡路的城墙）结算并可随 Explosive Ammo 溅射。
- **转化命中事件**：转化本身不扣血也不溅射，但在增加进度后仍以控制者触发目标的 `OnMechBeHit`（如激活 Void Eye 电磁装甲）并以控制力作为伤害值派发共享命中效果（如 Absorption Module 吸血、Electromagnetic Interference 挂 Buff）。

## 控制进度与阵营转换

- 攻击开始或换目标时 `ControllEffect.Start` 将技能登记到目标的 `TeamTranslationSystem.translatingDatas`（按加入保序；`Stop` 或施放者阵亡当帧移除，末条移除即删键）。每次转化命中累加进度并将控制者加入受击者攻击者列表。
- **更新时机**：`TeamTranslationSystem.Update` 运行在 `CommanderSkillSystem` 与 `MineSystem` 之后、`FightCoreSystem` 之前（故战场技能/地雷同帧压血可立即触发叛变）。逐键复查存活且 `life <= progress`（不计护盾）的单位，将其转至首个登记光束所属阵营。两个 Hacker 同帧互转时，先转者令后转者停光束，最终同归先转者方。
- **转换动作（`ChangeTeam`）**：
  1. **经验结算**：在仍站旧阵营时按“无击杀者”向新阵营发放全额助攻经验池（叛变单位自身不占名额也不分经验）。
  2. **清除 Buff**：后入先清所有不在 `hacker_cannot_clear_bufflist`（如 150002、Photon Emission 无敌、Scorching Charge、Combat Evolvement/Kinetic Charge 叠层、8028）中的 Buff（若撤除最后一个禁科技 Buff 则立即恢复科技）。
  3. **移交列表与归属**：追加至新阵营末尾（更新序排在新方全员之后）；受控期间 `GetMechTeam` 为空、统计走独立记录器（召唤物携带原统计移交）。若活着的部署单位被重新夺回原阵营，则移出 `translatedMeches` 并恢复原编队归属（经 Field Reassembly 在敌方复活仍无编队归属）。在途弹道仍按发射时阵营结算伤害。
  4. **中止相关技能**：通过 `FightSkill.OnChangeTeam` 中止所有锁定该单位及该单位自身的技能（已空闲保持空闲，空闲重搜时清空攻击目标；已冷却继续冷却；其余进冷却或回空闲，常驻先发激活态下的主技能保持锁定；非驻先发在目标换阵营回空闲时立即交还主技能，不改移动态）。
  5. **Enhanced Control 回血**：若首个带正 `CBLifeRecoveryRate` 的光束生效，转阵营后经 `FightMech.RecoveryLife` 补血至 `trunc(max_life × rate)`（禁回复 Buff 下无效）。一方全员被转视同全灭并拆塔。

## 叛变单位阵亡、索敌与护盾

- **阵亡归还**：部署单位在敌方阵亡时，先入 `DeadEffectSystem`（统计仍归敌方），`OnDead` 时由 `TeamTranslationSystem.OnMechDead` 归还原阵营（触发相关技能 `OnChangeTeam`）并重新插回原阵营树（死后不再移出，可供后续附近击杀的 65 m 经验范围检出）。召唤物不归还原阵营。叛变自爆单位先在当前敌方留下火地形再归还。
- **转阵营后的技能与搜索**：若帧初 `PreCalculate` 选出的最优目标本帧已转至己方，`ScoreRatingTargetSelector.TrySelect` 拒绝预选并按实时位置重算 `Select`；移动处于攻击态而技能转空闲时，运动不自动退回移动态，直至超射程。
- **护盾**：光束不穿战场护盾/Barrier，改打护盾造成伤害效果；个人护盾（Portable Shield）既不拦光束也不计入转化血线。

## 锚点

- 模块序、两类效果与热身伤害：`FightController.AddModules`、`FightControllBeamSkill.GetAttackEffect`、`FightControllBeamSkill.GetDamage`、`FightControllBeamSkill.DAMAGE_MODIFIER`、`ControlBeamDamageCalculator.GetAttackDamage`、`NormalAttackPerformer.TryPerformEffect`、`DamageEffect.Perform`、`ControllEffect.Perform`、`FightSkill.DispatchHitDamageEvent`、`LifeStealEffectProvider.GameRiver.Fight.IHitEffectPerformer.PerformHitEffect`、`FightMech.IsSimulateMech`、`TeamTranslationSystem.IsIgnoredMech`、`IIgnoreBuffDataSouce.IgnoreControllerBeam`
- 进度追踪、转阵营与 Buff/技能处理：`ControllEffect.Start`、`ControllEffect.Stop`、`TeamTranslationSystem.Add`、`TeamTranslationSystem.Remove`、`TeamTranslationSystem.Translate`、`TeamTranslationSystem.translatingDatas`、`TeamTranslationSystem.Update`、`TeamTranslationSystem.ChangeTeam`、`TeamTranslationSystem.IsTranslatedMech`、`FightActor.ChangeTeam`、`FightTeamController.AddActor`、`ExpSystem.CalculateExp`、`ExpSystem.IsValidOwner`、`FightMech.GetMechTeam`、`ProjectileSystem.Create`、`ProjectileController.Init`、`ProjectileController.GetTeamController`、`BuffManager.RemoveBuffEffect`、`Config.GetTeamTranslationIgnoredBuffs`、`IBuffData.IsSameBuff`、`FightSkill.EnterFight`、`FightSkill.OnChangeTeam`、`FightActor.OnChangeTeam`、`FightSkill.ChangeLockTarget`、`FightSkill.StopAttack`、`FightSkill.ChangeToIdleState`、`SkillManager.IsPermanentPreemptiveSkillActive`、`SkillIdleState.Enter`、`SkillIdleState.CanStartSearchTarget`、`SkillAttackState.Update`、`PreemptiveSkillEnterIdleBehaviour.Execute`、`PreemptiveSkillController.RemovePreemptiveSkill`
- 强化控制、叛变阵亡与重搜：`ControllBeamLifeRecoveryTechnologyData.GetRecoveryRate`、`ControllBeamLifeRecoveryTech.AddData`、`ControllBeamLifeRecoveryTech.RemoveData`、`SkillDataChangeFloat.CBLifeRecoveryRate`、`FightMech.RecoveryLife`、`TeamTranslationSystem.OnMechDead`、`TeamTranslationSystem.IsMechInFightGroup`、`FightTeam.AddMech`、`ExpSystem.AddRangeUnit`、`DeadEffectSystem.Update`、`ScoreRatingTargetSelector.TrySelect`、`MainSkillSearchTargetController.PrepareSearch`、`MotionAttackState.Update`、`MotionAttackState.AttackRotate`

## 未确立

- 叛变单位阵亡恰逢终局时清除空闲武器目标的具体方法、携带己方 Barrier 或身处旧方护盾内时被转阵营的交互，以及 Hacker 其余科技尚未覆盖。
