# 科技效果基线与科技禁用（Technology Effects）

本规则记录单位科技的通用数值修正、弹道属性与射程/锁目标改写，以及 EMP 禁用科技的全局切换机制。各专项科技家族已按机制域拆分如下：

- [extra_weapons.md](extra_weapons.md) — 额外武器、副武器、先发与支援技能
- [tech_buffs.md](tech_buffs.md) — 增益/减益科技、忽略 Buff 效果与附带 Buff 的次生伤害
- [tech_combat_effects.md](tech_combat_effects.md) — 斩杀线、百分比附加伤害、连锁跳跃、击杀/亡语爆炸、火与亡语酸液、高血量优先索敌
- [tech_defense_and_summons.md](tech_defense_and_summons.md) — 伤害分摊/网格增伤、反应装甲、产盾、残骸回收、维修阵列、重生、生产线/亡语召唤与单位导弹拦截
- [tech_movement_and_modes.md](tech_movement_and_modes.md) — 紧急隐身、光学隐匿、潜地减伤、阵地模式、松散阵型、灭火器、空地形态切换与近战模式

归属与研发价格见 [unit_techs.md](unit_techs.md)，数值组合公式见 [officer_effects.md](officer_effects.md#修正组合规则)，目录提取字段见 [`catalogs/README.md`](../../catalogs/README.md)。

## 等级索引数值修正、溅射与多发弹道

- **统一修正通道**：`TechnologyData` 与军官共享 `ICommonMechDataChangeDataSource`，同一组合公式 `(base + Σ value) × (1 + Σ enhance) × Π (1 − impair)` 合并到同一属性通道（如科技与军官的射程值合并存入同一 `attack_range_value`；间隔值以 `FPoint` 秒先组合再折算为帧；`projectile_life_rate` 乘以技能弹道基础生命并截断且最低为 `1`）。`High-Speed Engine`（`MobilityIntensifyTech`）战斗内等价于普通移速科技。
- **按等级查表**：每项修正均为 `List<FPoint>`，成长列表为首项乘以等级并逐项取整。战斗按单位 `CardLevel`（0 起算，超界取末项）一次性读取，因为单位等级仅在回合间经 `UnitSystem.ChangeLevel` 变更。
- **锁定反转与最小射程**：带 `isInverseIsLockTarget` 的科技（Siege Mode / Saturation Bombardment）向技能写入 `IsLockTarget`（原锁写 `-1`、不锁写 `+1`），使锁定技能转为落点射击、反之亦然；`min_attack_range_value`（整米）累加至 `MinAttackRangeValue`。
- **溅射科技（`SplashTech`）**：除基础数值外，按等级将 `range` 累加至技能 `SplashRangeValue`（覆盖主技能与编组/批武器各槽）。
- **多发弹道科技（`MultiAttackTech`）**：按等级累加 `ProjectileCountValue`、`ProjectileDurationValue`（≤ 0 时以 `PROJECTILE_INTERVAL` = 0.2 s 兜底）与 `ProjectileRandomRange`（> 0 且双武器时才建位置偏移控制器轮流发射）。运行中弹道数变更（含 EMP 禁用或恢复）会立即重建全部受影响技能（含批武器各枪）的 `AttackPerformer`：在飞弹道保留，未发余弹丢弃，下一次攻击帧按新数量重启连发且不增加攻击计数；若重启前退出攻击态则停止该执行器。

## 科技禁用（Switched Off）

- **引用计数与生命周期**：`CBEC_DisableTechnology` 维护单位的禁科技 Buff 计数；首个到达立即调用 `FightEffectMananger.DisableEffect`，最后一个离开（到期、`OnDead` 调用 `ExitFight` 清 Buff 或战斗结束）调用 `EnableEffect` 恢复。清 Buff 按倒序逐个移除，最后一个禁科技 Buff 的 `Exit` 先恢复科技，随后才卸载更早的 Buff（如 Combat Evolvement 生命倍率）。单位阵亡瞬间清除禁科技 Buff 后，在飞弹道以恢复后的科技结算。
- **筛选与优先级边界**：仅 `CanDisable == true`（即 `ignoreElectricEffect == false`）的科技源会被禁用；军官、装备、能量塔技能、战场技能及豁免科技（如 Dual Wield、Melee Mode、部分 Buff 科技）不受影响。对于 `SingleEffectProvider`，若高优先级装备覆盖了同类科技作为 `Current`（如 Nano Repair Kit 压过 Field Maintenance），EMP 既不禁装备也不卸载该科技的普通生命修正。侧翼行军（`IsSuperDeployment`）期间非永久源不执行禁用卸载，仅记录禁用态，抵达 `ExitTravel` 激活后再按当前禁用态刷新。
- **切换顺序与时钟刷新**：`EnableEffect` 先恢复 `IUnitStateModifiler`（如 Land Cruiser）再恢复其余科技，`DisableEffect` 相反；`DisableIncompatibleEffect`/`EnableIncompatibleEffect` 同步在中间态切换依赖空间域的条件军官。每次源数据变动后，`FightMech.RefreshLifeData` 按满血保满、残血保比例刷新血量；`Technology.AddData`/`RemoveData` 逐源对每个通过 `AvaliableCheck` 的技能（含所有主组子槽及继承主伤的已禁额外武器）调用 `RefreshDatas`，重算无抖动新间隔——恰好等于旧间隔的时钟跟随新间隔，其余保留已过时间（逐源刷新会产生中间态对齐效应）。
- **各类提供者的禁用与恢复**：
  - **普通/护甲/增伤/溅射/多发/对空反转**：移除/重加源数据；对空科技（`AirAttackEffectProvider`）借基类卸载 `AirAttackValue`，目标域校验在当前一击打完后丢弃不可攻击目标。
  - **吸血/次生伤害/斩杀线/残骸回收/击杀爆炸**：移除/重加技能命中或预命中回调（残骸回收同时注销管理器并丢失历史击中记录；击杀爆炸在回调内亦判禁科技）。
  - **额外武器与产线**：`ExtraSkillProvider.DisableSkill` 禁用对应源的全部额外技能（空闲不再搜攻，攻击中打完当前一击/连发后结束并丢锁；不自动重开）；科技生产线清空 `isEnable`（计时继续但不产出，解禁后到期即产；装备产线不受影响）；潜地破土召唤线注销回调。
  - **随身战场护盾 / 反应装甲**：护盾记残能并停用，恢复时原残能不补满插至队尾；反应装甲移除减伤但保留剩余次数。
  - **特定索敌 / 编组 / 阵地 / 潜地 / 隐身 / 隐匿 / 灭火 / 维修 / 亡语 / 拦截**：特定索敌切回 `Normal`；编组移出管理器（保留距离，但死后解禁距离归零不再成组）；阵地立即到期拆阵且解禁不重建；潜地立即浮出并停用；紧急隐身计为已触发并显形（未伤前恢复可再触发）；光学隐匿开始显形并停机；灭火/维修归零停机；亡语（酸液/召唤/重生/自爆）移出控制器且执行时再判 `IsTechnologyDisabled`；单位导弹拦截立即丢锁停机并归还主技能。
  - **自加 Buff 与周期控制器**：带 `isClearSelfBuffWhenDisableTech` 的自加 Buff 由 `ClearSelfResourceBuffByDisableTech` 清理（非叠加 Buff 移除，叠加 Buff 保留层数但清零非血量倍率并停叠，血量倍率于下一次步进卸载并二次刷新残血，解禁后下一次步进从原层数继续叠加）；单位只要存在可禁用的 Buff 科技，其 `BuffEffectProvider` 会暂停下属全部可禁用周期控制器并卸载监听器（恢复时 `timeSum` 归零重计）。

## 锚点

- 数值基线、等级与弹道生命：`TechnologyData.lifeChangeRate`、`TechnologyData.damageChangeRate`、`TechnologyData.attackRangeChangeValue`、`TechnologyData.GetDamageChangeRate`、`TechnologyData.GetMinAttackRangeChangeValue`、`Technology.AddData`、`TechnologyFactory.Create`、`MobilityIntensifyTech.MobilityIntensifyTech`、`MechTeam.ChangeLevel`、`UnitSystem.ChangeLevel`、`SkillDataChangeInt.IsLockTarget`、`SkillDataModifier.AddData`、`SkillDataModifier.RemoveData`、`FightSkill.IsLockTarget`、`FightSkill.GetMinAttackRange`、`SkillDataChangeFloatRate.ProjectileLifeRate`、`FightProjectileSkill.GetMaxLife`、`DataSet.GetDataFloatAddRate`、`DataSet.GetDataFloatReduceRate`
- 溅射与多发弹道：`SplashTech.AddData`、`SplashTechnologyData.GetRange`、`FightSkill.GetSplashRange`、`MultiAttackTech.AddData`、`SkillDataChangeInt.ProjectileCountValue`、`SkillDataChangeFloat.ProjectileDurationValue`、`ProjectileCountProperty.Refresh`、`ProjectileDurationProperty.Refresh`、`ProjectileRandomRangeProperty.Refresh`、`ProjectileSkillAttackController.Init`、`SkillAttackController.PrepareAttackPerformer`、`ProjectileMultiAttackPerformer.TryPerformEffect`、`ProjectileMultiAttackPerformer.OnStartFirstPerform`、`ProjectileMultiAttackPerformer.MultiAttackTargetPositionController.GetAndDeletePositionOffsets`、`SkillAttackState.Exit`、`SkillAttackController.Exit`、`SkillAttackController.AttackingController.Stop`
- 科技禁用与恢复框架：`CBEC_DisableTechnology.Enter`、`CBEC_DisableTechnology.Exit`、`FightEffectSystem.DisableEffect`、`FightEffectMananger.DisableEffect`、`FightEffectMananger.EnableEffect`、`FightEffectMananger.DisableIncompatibleEffect`、`FightEffectMananger.EnableIncompatibleEffect`、`EffectProvider.EnableCheck`、`EffectProvider.DisableEffect`、`EffectProvider.EnableEffect`、`IEffectProviderDataSource.CanDisable`、`Technology.CanDisable`、`ArmorStrengthenEffectProvider.DisableEffect`、`LifeStealEffectProvider.DoDisableEffect`、`SecondaryDamageIntensifyEffectProvider.DisableEffect`、`SearchTargetSpecificProvider.DisableEffect`、`SearchTargetSpecificProvider.DoDisable`、`SearchTargetSpecificProvider.DoEnable`、`SearchTargetController.SetTargetSelector`、`BuffEffectProvider.DisableEffect`、`BuffEffectProvider.DoDisableCycle`、`BuffEffectProvider.DoEnableCycle`、`BuffCycleController.RemoveListener`、`BuffManager.ClearSelfResourceBuffByDisableTech`、`Buff.ResetAdditiveEffectStackByDisableTech`、`IBEC_AdditiveEffectBuff.AddAdditiveStack`、`IBEC_AdditiveEffectBuff.RefreshAdditiveEffect`、`IBEC_ChangeMaxLife.DoAdditiveEffect`、`PermanentPreemptiveActiveConditionLifeController.CheckCanActive`、`PreemptiveSkillController.Update`、`DeadEffectSystem.OnActorDead`、`DeadEffectController.IsAvaliable`、`ExplosionSkillData.IsTechnologyEffect`、`FightMech.RefreshLifeData`、`FightSkill.RefreshAttackInterval`、`FightSkill.RefreshDatas`、`ExtraSkillProvider.DisableSkill`、`ExtraSkillProvider.EnableSkill`、`FightSkill.Disable`、`FightSkill.Enable`、`SkillIdleState.Update`、`SkillAttackState.CheckAttackable`

## 未确立

- 技能多类命中回调并发执行序（按 provider 注册序：残骸 → 吸血 → Buff → 主火 → 击杀爆炸）、残血单位遭禁科技时的血量比例舍入细节、生产/召唤单位入场后的拦截/隐身/编组/阵地/维修/重生完整激活链路、活跃永久先发技能或非标准额外技能被禁用分支，以及尚未接入的其余科技子类均按名拒绝或仅从构建读出。
