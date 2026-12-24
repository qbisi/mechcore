# 伤害、防御与回复（Damage & Defense）

本规则涵盖基础伤害与溅射、次生伤害、吸血、自愈维修、个人能量护盾与护甲减伤的统一结算规则。伤害入口架构见 [fight_architecture.md](fight_architecture.md)，战场护盾见 [contraptions.md](contraptions.md#战场护盾与随身护盾)。

## 伤害结算、目标树与溅射

- `FightCalculator.PerformHitTargetEffect` 对已阵亡目标立即返回（避免重叠火重复致死）；`ReduceLife` 将实际失血钳制为 `min(currentLife, incomingDamage)`。伤害均计入技能基础减伤 `DamageReduceRateBase`（含 `allWeaponReduceDamageRate`）。
- **空间树序**：开战按“塔（加载序）→ 单位 → 水晶 → 建筑（各自按 `ActorComparer`）”插入 `FightTeam` 四叉树（叶容量 20、分裂倒序下放且永不合并）；查询始终先遍历节点自身元素再按序遍历子节点。单位阵亡先移出空间树，再触发 Buff 亡语召唤。
- **溅射规则**：半径为描述基础值加上所有 `SplashRangeValue` 之和（不乘比率）；使用快速开方 `SqrtFastest` 测边到边距离，仅波及与目标同空间域（直击/激光取目标当前 `IsFly`，弹道取创建时 `targetType`）且可见度至少为 `Stealth`（跳过潜地单位）的敌方对象。

## 次生伤害（Secondary Damage）

- 在主命中及主命中回调结束后触发（仅需提供者仍处于启用态——当帧已死但未跑 `OnDead` 时仍触发，科技禁用时跳过），以落点为圆心、取主目标**当前** `IsFly` 空间域（即使主弹道原为对地），波及范围内所有未被主命中击中的对象（除非允许重复命中主目标）。
- **倍率与护盾**：若 `CanBeAffectedByBuff` 为真，仅吃攻击者**倒塔 Buff 倍率**（不吃其他攻击加成）及受击者全部受击倍率（含远程减伤）；受战场护盾拦截规则与普通溅射相同（主命中已破之盾不再保护盾内单位）。附带 Buff 的次生伤害见 [technology_effects.md](technology_effects.md#a-second-damage-that-writes-a-buff)。

## 吸血（Lifesteal）

- 每次技能/弹道命中将实际扣血总量与战场护盾吸收能量之和交由 `SkillHitEffectController`；吸血按 `trunc(sum × multiplier)` 回复存活拥有者（上限最大生命，受禁回复 Buff 阻断；炮台/导弹/战场技能不触发）。
- **优先级与回调序**：同一单位仅最高优先级吸血源生效（装备优先于科技，不叠加；EMP 仅禁科技源）。注册序按各 `EffectProvider` 首个数据源 `GetID()` 升序排列（EMP 禁用后重开会追加至末尾）；`SkillManager.AddSkill` 后加的新技能不继承既有命中回调（如侧翼抵达后创建的 Melee Mode 不带预先注册的 Absorption Module）；主源可覆盖编组额外武器，独立额外武器仅在带正伤害倍率时接入主源（Absorption Module 覆盖主/副全技能）。

## 自愈维修（Repair）

- 每帧全员与弹道更新后，存活且残血的注册单位推进启动时钟（初始 `-1 s`，即 20 帧达 `0`）与间隔时钟（标准 `0.1 s` = 2 帧），到期回复 `trunc(max_life × rate)`（回满再伤不重置启动时钟）。
- 注册序在开战按 `SkillOwnerComparer` 排序，后续召唤/抵达追加；被控制换阵营**不迁移**控制器所属方，仍在原阵营列表原位更新。装备优先于科技；状态 `1`（`Underground`，如 Burrow Maintenance）仅在地下期间推进两时钟；单位携带的任一维修科技遭 EMP 禁用时整个控制器暂停。

## 个人能量护盾与护甲减伤

- **个人能量护盾（Portable Shield / Energy Shield 科技）**：开战生成 `trunc(max_life × rate)` 护盾（装备优先于科技，科技恒为 `1.0`），满盾或非空时承受整次 `>= 1` 伤害（溢伤不穿血，不回复）。遭禁科技时停用并按比例保存残盾（不再吸伤，但斩杀线仍视其有盾），解禁按保存比例恢复。
- **护甲减伤（Armor）**：在受击倍率结算之后、个人护盾之前，扣除所有已生效护甲科技按当前等级查表的 `reduce_damage_value` 之和，正伤害最低保底 `1`（仅空投砸落伤害豁免护甲，火/Buff/爆炸均吃护甲）。侧翼行军单位在抵达激活后才获得护甲减伤。

## 锚点

- 伤害、溅射、树序与次生伤害：`FightCalculator.PerformHitTargetEffect`、`FightCalculator.ApplyDamageTakenRate`、`FightCalculator.IsInRange2D`、`FightCalculator.IsValidTarget`、`FightActor.ReduceLife`、`FightActor.OnDead`、`FightActor.IsValidTarget`、`FightActor.damageTakenDataModifiers`、`FightMech.OnDead`、`FightMech.GetDataFloatAddRate`、`FightMech.GetDataFloatReduceRate`、`BuffManager.OnMechDead`、`BuffManager.GetTowerBuffDamageChangeAddRate`、`BuffManager.GetTowerBuffDamageChangeReduceRate`、`BuffManager.GetAmplifyDamageAddRate`、`BuffManager.GetAmplifyDamageReduceRate`、`SummonSystem.DoCreateMech`、`FightSkill.GetDamage`、`FightSkill.GetSplashRange`、`SplashEquipment.AddData`、`MechDataModifer.TryAddCommonData`、`SkillDataChangeFloat.SplashRangeValue`、`SkillDamageProvider.GetTargetType`、`ISkillData.IsDiffusion`、`DamagePerformer.PrepareRangeTargets`、`DamagePerformer.PerformSingleEffect`、`DamagePerformer.PerformRangeEffect`、`DamagePerformer.PerformSecondaryEffect`、`DamagePerformer.PerformSecondaryRangeEffect`、`DamagePerformer.PerformSecondaryHitTargetEffect`、`DamagePerformer.CheckSecondaryDamageApplied`、`DamagePerformer.CalculateSecondaryDamageByAttackerBuff`、`SecondaryDamageIntensifyEffectProvider.DoActive`、`SecondaryDamageIntensifyEffectProvider.DoDeactive`、`SecondaryDamageInfo.SplashRange`、`SecondaryDamageInfo.CanMainTargetBeHit`、`SecondaryDamageInfo.Damage`、`SecondaryDamageInfo.CanBeAffectedByBuff`、`ISkillOwner.IsTechnologyDisabled`、`RangeTargetCalculator.CalculateRangeActors`、`RangeTargetCalculator.CalculateRangeActorsInternal`、`RangeItemController.UpdateAffectedActorChange`、`FightTeam.CreateQuadtree`、`FightTeam.OnFightStart`、`FightUtility.CalculateDistance2D`、`FVector2.Distance`、`FPoint.RawSqrt`、`FPCSMath.SqrtFastest`、`ActorVisibility.Stealth`
- 吸血与命中回调序：`IDamageProvider.DispatchHitDamageEvent`、`FightSkill.DispatchHitDamageEvent`、`SkillHitEffectController.PerformHitEffect`、`LifeStealEffectProvider.PerformHitEffect`、`ILifeSteal.GetLifestealMuliplier`、`FightMech.StealLife`、`BuffManager.IsRecoverDisabled`、`FightActor.AddLife`、`EffectProvider.Sort`、`EffectProvider.IsOverrideEffect`、`FightEffectMananger.Sort`、`FightEffectMananger.RegisterMechEvent`、`BuffEffectProvider.DisableEffect`、`BuffEffectProvider.EnableEffect`、`BuffCycleController.UnregisterMechEvent`、`BuffCycleController.RegisterMechEvent`、`Equipment.GetPriority`、`Technology.CanDisable`、`SkillManager.AddHitEffect`、`SkillManager.AddSkill`、`SkillDataModifier.AvaliableCheck`、`MeleeModeEffectSystem.AddOwner`、`MeleeModeEffectSystem.AddMeleeSkill`
- 自愈维修：`AutoRecoveryEffectProvider.DoActive`、`AutoRecoveryEffectProvider.DoDeactive`、`TeamAutoRecoveryManager.OnFightStart`、`TeamAutoRecoveryManager.AddMech`、`TeamAutoRecoveryManager.RemoveMech`、`TeamAutoRecoveryManager.Update`、`TeamAutoRecoveryManager.RecoveryMech`、`IAutoRecovery.GetStartTime`、`IAutoRecovery.GetRecoveryDuration`、`IAutoRecovery.GetRecoveryLIfeRate`、`FightMech.RecoveryLife`、`FightUtility.SkillOwnerComparer`、`FightEffectSystem.OnEnterFight`、`AutoRecoveryStateType.Normal`、`FPoint.op_GreaterThanOrEqual`
- 个人护盾与护甲：`EnergyShieldProvider.AddEffect`、`IEnergyShieldSource.GetLifeRate`、`EnergyShieldEquipment.GetLifeRate`、`EnergyShieldTech.GetLifeRate`、`FPoint.One`、`EnergyShieldController.Open`、`EnergyShieldController.RefreshMaxEnergy`、`EnergyShieldController.ReduceEnergy`、`EnergyShieldBehaviour.IsAvaliable`、`FightMech.OnHitted`、`ArmorStrengthenEffectProvider.EnableEffect`、`IArmorStrengthen.GetReduceDamageValue`、`MechDataChangeInt.ReduceDamageValue`、`ArmorStrengthenTechnologyData.GetReduceDamageValue`、`ISkillOwner.GetLevel`、`SkillData.GetDamage`、`FightMech.GetDataInt`

## 未确立

- 次生伤害的二次命中回调（`DispatchSecondaryDamageEvent` 触发吸血/击杀爆炸等）、禁科技状态下个人护盾与自愈的实机验证、生命上限变动时个人护盾按比例刷新（`RefreshLifeData`）、禁回复 Buff 下吸血、装备护甲（`ArmorStrengthenEquipment`）及带 Buff 次生伤害的完整覆盖均尚未有独立实机夹具。
