# 攻击特效与索敌科技（Combat-Effect & Targeting Technologies）

本规则记录在命中、击杀、阵亡或索敌阶段改变伤害与目标选择的专项科技：斩杀线、百分比附加伤害、连锁跳跃、击杀爆炸、亡语爆炸、火与亡语酸液以及高血量优先索敌。禁科技时的切换规则见 [technology_effects.md](technology_effects.md#科技禁用switched-off)。

## 斩杀线（Dead-line / Culling Rounds）

`DeadLineEffectProvider` 为主技能注册预命中回调（`PerformPreHitEffect`），先于伤害与护盾结算：对存活非建筑单位，若当前血量 `<= GetDeadLineValue(level)` 且无残余个人护盾（除非行设忽略护盾）且攻击方未禁科技，则以自杀形式直接扣除全部剩余血量（无视减伤、护盾与隐身），不再结算常规命中伤害；攻击方计入实际扣血伤害，受击方计入斩杀线数值的承伤，事件不归属技能或弹道。

## 百分比附加伤害（Additional Damage / Ionization）

`AdditionalDamageProvider` 为主技能（及勾选 `extraSkillEffect` 的额外技能）注册命中回调：主命中（不含次生伤害）后对仍存活的受击目标调用 `FightActor.OnHitted` 追加 `trunc(remainingLife × rate)` 无源伤害。该伤害不吃受击增减伤倍率与护甲，先耗个人护盾再扣血，且不派发命中事件（不计入录制伤害与统计）。

## 连锁跳跃（Chain / Iteration Hit）

- **记录与启动**：`IterationHitEffectProvider` 在主技能（含 Raiden 编组各槽）主命中后，将受击目标写入单位的 `FightMechIgnoreTargetManager`；若该技能当前无进行中连锁，则于落点启动延迟 `GRTimer`（0.2 s）。
- **随机跳跃**：定时器到期在 60 m（边到边）内枚举完全可见的敌方单位与防御墙（剔除塔与拦截器等非墙 `FightCrystal`），优先从 25 m 内未被忽略集合记录的候选中用本方随机数流抽取一个（无则放宽至 60 m），按 `trunc(currentSkillDamage × PowFastest(rate, hop))` 经 `DamagePerformer.Perform` 结算为主技能命中（可触发命中回调但不再起新连锁）。跳满次数或无合法目标时结束；单位所有技能连锁均结束后清空忽略表。
- **宿主阵亡**：`SkillManager.ExitFight` 立即清空忽略表但不取消已挂起的跳跃定时器，故宿主死后待跳的连锁可能再次命中先前击中过的目标。

## 击杀爆炸（Kill-explosion / Wreckage Detonation）

`KillExplosionEffectProvider` 在主技能主命中后，按受击顺序遍历击中的单位（跳过非单位）：凡已阵亡且击杀者为本单位者，于死点按死者的空间域（空中只炸空中、地面只炸地面）对敌我双方溅射（吃本方倒塔 Buff 倍率，无技能归属）；一旦遇到首个仍存活或死于他人之手的目标即立即中止遍历，其后死者不再引爆。

## 亡语爆炸（Dead-explosion / Final Blitz）

`DeadExplosiveTech` 经 `DeadEffectProvider` 挂入 `DeadEffectSystem` 的爆炸控制器：单位阵亡时于死点向本单位可攻击空间域内敌我对象（`enableFriendlyFire`）在 `unitRadius + range` 范围内结算伤害，Final Blitz 按 `explosiveDamageCondition = 1` 取死时最大生命值 × 倍率，不留地形；连环炸死的目标于同帧继续引爆。通用控制器在执行期再次校验 `IDeadEffect.IsTechnologyEffect` 与 `IsTechnologyDisabled`，故致死 EMP 命中在入队后再挂 EMP 仍会压制引爆。

## 主技能产火与亡语酸液（Fire & Dead Acid）

- **主技能产火（`FireIntensifyTech`）**：将等级对应的 `fire_range` 与 `fire_life_time` 写入单位 `DataSet`（与燃火额外武器共存则拒绝）。主技能每次主命中（含空地落点，不含次生伤害、禁科技或当前主目标在空中）调用 `RangeItemSystem.AddItem` 生成地面火。若锁目标与首个受击单位阵营不同或无锁，且主技能持有护盾目标，则将火点投影至护盾表面（无护盾且锁目标技能则取锁目标位置）；宿主阵亡 `ExitFight` 会清空护盾缓存，此后滞空弹直接落在实际命中点。
- **亡语酸液（`DeadAcidRangeItemTech`）**：`DeadEffectSystem` 固定按 **Buff → 酸液 → 爆炸 → 召唤 → 重生** 顺序于 `OnDead` 之前执行。未禁科技且已着陆的阵亡单位在死点按当前阵营生成无限时单回合酸液（与战场技能酸液同源）。

## 高血量优先索敌（Fortified Target Lock）

`SearchTargetModifyTech` 激活时将主技能选择器切换为 `LifePriorityTargetSelector`（非 `ScoreRatingTargetSelector`，不参与帧初预准备而走实时 `Select`）：从通过过滤器的候选中筛选处于 `[minRange, range]` 边到边射程内当前血量最高的一组（含并列）交予底层评分器择优；射程内无目标时回退全部候选。禁科技时切回 `Normal`。

## 锚点

- 斩杀线与附加伤害：`DeadLineEffectProvider.RegisterMechEventInternal`、`DeadLineEffectProvider.PerformPreHitEffect`、`DamagePerformer.PerformHitTargetEffect`、`DeadLineTech.GetDeadLineValue`、`AdditionalDamageTech.GetReduceLifeRate`、`AdditionalDamageProvider.PerformHitEffect`、`FightActor.OnHitted`、`FightMech.OnHitted`、`FightEffectMananger.Sort`
- 连锁跳跃：`IterationHitEffectProvider.PerformHitEffect`、`HitEffectControl.Init`、`IterationEffectSystem.IsIteration`、`FightMechIgnoreTargetManager.AddIgnoreBySkillHit`、`FightMechIgnoreTargetManager.OnExitFight`、`SkillManager.ExitFight`、`SkillDamageProvider.CalculateDamagePosition`
- 击杀爆炸与亡语爆炸：`KillExplosionTech.GetExplosionDamage`、`KillExplosionEffectProvider.DoEnableEffect`、`KillExplosionEffectProvider.DoDisableEffect`、`KillExplosionEffectProvider.PerformHitEffect`、`KillExplosionEffectProvider.KillExplosionDamageProvider.GetDamage`、`KillExplosionEffectProvider.KillExplosionDamageProvider.GetTeamController`、`KillExplosionEffectProvider.KillExplosionDamageProvider.GetEffectTargetType`、`KillExplosionEffectProvider.KillExplosionDamageProvider.GetTargetType`、`KillExplosionEffectProvider.KillExplosionDamageProvider.GetSplashRange`、`KillExplosionEffectProvider.KillExplosionDamageProvider.CalculateDamagePosition`、`KillExplosionEffectProvider.KillExplosionDamageProvider.DispatchHitDamageEvent`、`SkillManager.AddHitEffect`、`FightActor.ReduceLife`、`FightActor.IsAlive`、`DeadExplosiveTechnologyData.GetRange`、`DeadExplosiveTech.GetDamageMultiplier`、`DeadExplosiveController.PerformDeadEffect`、`DeadExplosiveDamageProvider.GetDamage`、`FightActor.lifeGauge`、`IDeadEffect.IsTechnologyEffect`、`FightMech.IsTechnologyDisabled`、`DeadEffectController.IsAvaliable`、`ExplosionSkillData.IsTechnologyEffect`
- 火、亡语酸液与高血量索敌：`FireIntensifyTechnologyData.GetRange`、`FireIntensifyEffectProvider.AddEffect`、`IHitEffectPerformer.PerformHitEffect`、`GroundFireController.GetFireMech`、`RangeItemSystem.AddItem`、`MechDataModifer.AddData`、`FightSkill.ExitFight`、`DeadEffectSystem.Init`、`DeadEffectSystem.Update`、`DeadAcidRangeItemController.PerformDeadEffect`、`DeadAcidRangeItemTech.GetRangeItemRange`、`DeadAcidRangeItemTech.GetRoundDuration`、`DeadAcidRangeItemTechnologyData.PreProcess`、`DeadEffectProvider.DisableEffect`、`DeadEffectProvider.EnableEffect`、`SearchTargetModifyTech.GetSearchTargetType`、`SkillSearchTargetProvider.DoActive`、`FightSkill.ChangeSearchTargetType`、`SearchTargetController.Change`、`LifePriorityTargetSelector.Select`、`FightTransform.Distance2D`、`MainSkillSearchTargetController.PrepareSearch`、`SkillSearchTargetController.PerformNormalSkillSearch`

## 未确立

- 连锁击杀最后敌方单位后冷却态挂在待拆塔上的细微差异、Raiden 携连锁在正下方 Crawler 群上的索敌偏差、跳向非宿主护盾内目标的连锁拒绝边界，以及击杀爆炸吃倒塔 Buff/恢复/链式/死后滞空火箭与爆炸致死排在酸液之后的分支均尚未完全实机钉扎。
