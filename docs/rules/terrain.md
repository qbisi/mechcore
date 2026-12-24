# 动态地形（Dynamic Terrain）

`RangeItemSystem` 管理全部战中地面区域效果（`RangeItem`），按 `RangeItemType` 设 6 个独立 `RangeItemController`（初始化与更新序：`fire`、`oil`、`fog`、`fog_sand`、`acid`、`recovery_zone`；当前构建无 `recovery_zone` 来源）。实体是否生效以其位于对应控制器 `GetItems()` 集合中为唯一权威；创建入口包括战场技能落地（`RangeItemEffectController.PerformEffect`）与额外武器/亡语命中（`RangeItemSystem.AddItem`）。

## 战场技能地形

线形地形战场技能（Incendiary Bomb、Sticky Oil Bomb、Smoke Bomb、Acid Blast）按 [battle_skill.md](battle_skill.md) 排布与落点计时，每个子效果落地当帧生成半径 `subEffectRange` 的地形。

每帧在 `MineSystem` 之后、`FightCoreSystem` 之前，各控制器依次执行四步：
1. **倒序老化**：寿命到期以 `time_expired` 移除（火从落地帧起计 700 帧；烟雾无帧寿命）。
2. **双四叉树匹配**：每个控制器用 `FightQuadtree<RangeItem>`（最大深度 7、叶容量 20）与双方单位树交互（`GetInteractableNodes`，蓝先红后），命中全部存活、未隐匿且边缘进入地形范围的**双方地面单位**。
3. **进出维护**：不再命中的受影响单位倒序离场；新命中者进入首个匹配的地形；已受影响单位**保留原地形归属**直至离开或阵亡（即使原地形消失但仍站在下一个地形中）。
4. **周期触发**：带周期的控制器倒序推进计时器（按 `logic_step` 步进），到期归零并触发效果。

各类地形行为：
- **火（`fire`）**：进入当帧与每 4 帧（`fireAttackInterval`）造成 `Config.groundFireDamage`（54，无主、吃受击增伤与个人盾，击杀归敌方）；战斗结束一律移除。同一来源在 43-raw 容差内重叠落地时刷新旧火而非新建（`FightGroundFire.Reset`；但普通火与死亡爆炸火属不同提供者，独立共存）。
- **油（`oil`）**：进入与每 `duration - 1`（19）帧挂减速 Buff（`400001`，持续 20 帧，跨回合存留 2 回合）。
- **烟雾（`fog`）**：每 `duration - 1` 帧挂降射程 Buff（Smoke Bomb `-0.35`，作用于所有非近战主/副技能，保留 `FPoint` 精度，先加领域射程再乘 0.65，离开或复活后持续至 Buff 自然过期，免疫 Buff 装备如 Nullifier Armor 可免疫）；存留 1 回合。
- **沙雾（`fog_sand`）**：除周期挂降射程 Buff 外，`OnActorEnter` 附加远程减伤 `DamageDataConditionType.Remote`（`-30%`，覆盖弹道与非近战技能，不含火/爆炸/空投/战场技能），离开或阵亡即于 `OnActorExit` 撤除（Buff 仍待过期）。
- **酸（`acid`）**：进入与每 19 帧挂增伤 Buff（`500001`，`+1.5` 受击增伤），同时 `IBEC_ChangeLIfe` 每 10 帧（刷新 Buff 不重置步数）按 `ceil_away(max_life × 1.5%)` 扣血（`isDirectHit = true` 绕过个人盾、`isAmplifyDamageAffected = false` 不吃自身增伤；在单位移动之后结算，致死当帧中止该单位其余 Buff 更新）。

## 火油联动与留存油污

- **火点燃油**：新火落地时经油四叉树查出所有重叠油（`CircleRange.Overlaps`），依次移除并原地转为 30 m、700 帧、归属点火方的火并连锁引燃；新油落入已有火（先查火四叉树节点再检相交）立即原地燃烧。
- **火焰属性命中点燃油**：`EDamageType.Fire` 命中（Vulcan、Fire Badger）在伤害结算后、**早于技能命中回调（如 Napalm）**调用 `TriggerInteractableItem`，点燃溅射半径内所有未完全处于任意活跃护盾内的油。
- **跨回合留存油污**：开战前按蓝先红后顺序由 `CalculateAttackPositions` 展开保留端点并带 1 回合已耗寿命恢复；终局时所有单位离场、各地形回合数 +1、超 `effectDuration` 者 `round_expired`。
- 录制以原生指针标识地形（移出即墓碑），创建与移除事件排在当帧末尾（同帧生灭亦保留创建序身份与事件）。

## 网格（`GridBlockInt`）与护盾切割

- **5 m 网格**：常规地形为 `(position, radius)`；按 `useGrid` 切分时取半径对应模板（5 m 格，中心落在 `5k + 2.5` 格点，油 12×12、火 16×16、烟 20×20），两网格通过移位比较重叠；直径 `>= 80 m`（`GridBlockLong`）当前按名拒绝。
- **护盾拦截与切割**：不可穿盾的地形子效果下落撞盾时在盾面触发 `InterruptEffect`（不留地形、不伤盾，但油/酸仍执行 `PerformHitEffect` 对盾外范围内单位挂即时 Buff）。落地时若有活跃护盾（任一方）与圆相交，地形转为网格并扣除各护盾覆盖格（油烧成火或中心已按 3D 坐标落入首盾内者保留整格；后升护盾不切割已存地形）；留存油污有格则按原格恢复，无格则按圆恢复。

## 锚点

- 控制器更新序、四叉树匹配与各类地形效果：`RangeItemSystem.Init`、`RangeItemSystem.Update`、`RangeItemSystem.OnFightStart`、`RangeItemSystem.AddItem`、`RangeItemSystem.DoAddItem`、`RangeItemSystem.CheckInteractableItems`、`RangeItemSystem.TriggerInteractableItem`、`RangeItemSystem.GetRepeatItem`、`RangeItemController.RangeItemController`、`RangeItemController.Add`、`RangeItemController.Update`、`RangeItemController.UpdateItemStatus`、`RangeItemController.UpdateAffectedActorChange`、`RangeItemController.OnFightStart`、`RangeItemController.OnExitFight`、`RangeItemController.OnActorEnter`、`RangeItemController.OnActorExit`、`RangeItemController.AddAffectedActor`、`RangeItemController.GetEffectTargetType`、`RangeItemController.GetItems`、`RangeItemController.IsInteractable`、`RangeItem.IsTimeOver`、`RangeItem.AddRound`、`RangeItem.IsRoundOver`、`RangeItem.GetRange`、`RangeItem.GetBounds`、`RangeItem.GetCircleRange`、`RangeItem.Remove`、`RangeItemType.Fire`、`RangeItemType.Oil`、`RangeItemType.Fog`、`RangeItemType.Acid`、`RangeItemType.RecoveryZone`、`RangeItemType.FogSand`、`CS_Recovery`、`CommanderSkillGroupData.recoveryCommanderSkills`
- 烟雾、沙雾、火、油与酸专项逻辑：`FogController.GetAttackTarget`、`GroundFireController.GetAttackTarget`、`GroundFireController.PerformItemEffect`、`GroundFireController.IsIgnoreRoundDuration`、`FightGroundFire.Update`、`FightGroundFire.IsTimeOver`、`FightGroundFire.Reset`、`Config.groundFireDamage`、`Config.fireAttackInterval`、`BuffItemController.GetAttackTarget`、`BuffItemController.PerformItemEffect`、`BuffItemController.Add`、`BuffSystem.AddBuff`、`Buff.Init`、`Buff.Update`、`Buff.Reset`、`BuffManager.Update`、`BuffManager.GetAttackRangeAddRate`、`BuffManager.GetAttackRangeReduceRate`、`BuffManager.GetExtraAttackRangeAddRate`、`BuffManager.GetExtraAttackRangeReduceRate`、`AttackRangeProperty.Refresh`、`AttackRangeAirProperty.GetAttackRange`、`AttackRangeGroundProperty.GetAttackRange`、`FightSkill.IsMeleeAttack`、`IBEC_ChangeLIfe.Update`、`FogSandController.OnActorEnter`、`FogSandController.OnActorExit`、`FogSandController.GetAttackTarget`、`FightCalculator.PerformHitTargetEffect`、`FightCalculator.ApplyDamageTakenRate`、`FightCalculator.IsInRange2D`、`DamageRate.Apply`、`HitDamageInfo.damageDistance`、`IDamageProvider.GetAttackDistanceType`、`CS_Oil.GetFireLifeTime`、`FightMech.Update`、`FightMech.OnDead`、`MotionController.Update`、`FightActor.IsValidTarget`、`FightActor.GetBoundsRect`、`FightActor.GetBoundsCircle`
- 火焰命中引燃、四叉树与网格切割：`ProjectileSkillData.damageType`、`IDamageProvider.GetDamageType`、`DamagePerformer.PerformHitTargetsEffect`、`DamagePerformer.PerformRangeEffect`、`SkillDamageProvider.DispatchHitDamageEvent`、`FireIntensifyEffectProvider.PerformHitEffect`、`FightQuadtree.GetInteractableNodes`、`RectRange.Overlaps`、`CircleRange.Overlaps`、`CircleRange.Contains`、`FightRange.Overlaps`、`RangeItemEffectLayerGrid.OnAddRangeItem`、`RangeItemEffectLayerGrid.GenerateGrid`、`RangeItemEffectLayerGrid.IsInRange`、`FightCacheData.GetGridBlockInt`、`GridBlockInt.CalculateGridDataForCheck`、`GridBlockInt.Create`、`GridBlockInt.TryDisableGrid`、`GridBlockInt.ConvertToLocalSpace`、`GridBlockInt.Overlaps`、`GridBlockInt.CalculateBounds`、`GridBlockInt.RefreshMask`、`GridBlockInt.Sync`、`AdvancedEnergyShieldSystem.GetActiveEnergyShields`、`FightEnergyShield.GetRadius`、`CommanderSkillSubEffectAgent.OnHitEnergyShield`、`CSRC_Common.InterruptSubEffect`、`CommanderSkillSubEffectController.InterruptEffect`、`RangeItemEffectController.PerformEffect`、`CommanderSkillManager.CalculateAttackPositions`、`FightController.AddModules`

## 未确立

- 盾旁火焰命中跳过盾内油、正 `lifeChangeRate` 治疗型 Buff、整格未切割分支、`FogController.SelectBestTarget` / `FogSandController.SelectBestTarget` 以及单 ID 地形原位转类型均尚未有实机样本覆盖。
