# 扫射技能（Sweep）

扫射（`FightSweepSkill` / `SweepAttackPerformer`，代表单位 Abyss 主技能）在目标处展开一条分段的伤害条带，按间隔逐段推进打击。配置参数见 `catalogs/units.json`（`units.abyss.attack.path`）；Abyss 武器静息朝前且无独立旋转变换（`FightWeapon.rotateType`）。

## 条带几何与方向交替

攻击等待结束进入首帧准备（`FirstPrepare` → `CreateAttackArea`）时确定条带：

- **中心与方向**：若实际攻击目标为建筑则以建筑为中心，否则以锁定目标为中心；若扫射不穿盾、锁定目标在敌方护盾内且护盾中心更近，则中心改取护盾中心，但**条带朝向仍按原目标到自身的连线计算**（换中心不转方向）。若原目标与自身水平坐标完全重合，方向回退为 `-FightTransform.GetLookDirection`。启用 `isPerpendicular` 时方向旋转 90°。
- **奇偶交替与计数重置**：`SkillAttackController.totalAttackCount`（每次 `PerformAttack` 递增）为偶数时沿反向扫射。离开攻击态不重置该计数；但 `EnterFight` / `ExitFight` 会调用 `ResetInFightAttackData` 清零（若战斗因待决召唤短暂停歇导致技能退出，恢复后重新从首次方向起算）。
- **分段**：长 `length`、宽 `width` 的条带均分为 `damage_times` 段 `LineRange`。

## 逐段打击、目标树与命中次数上限

- 经过 `damage_delay` 后每隔 `damage_interval` 打击下一段（Abyss 为每 2 帧一段，共 20 段）。每次打击区域覆盖**上一段起点到当前段终点**。
- **目标树粗筛**：先用 `LineRange` 查询敌方 `FightQuadtree`（`IsLinePassThroughRect` 会将斜率与截距转整后再判角点）；未命中的树节点内单位即使圆形几何相交也不会进入候选。
- **空间域与半径上限**：仅打击与起扫时瞄准目标同空间域（空/地）的敌人；同一单位被命中过之后，仅当**已命中次数低于其半径对应上限**（`GetMaxDamageTimesByRadius` 查 `hit_caps` 中首个 `>= 半径` 的条目，超出全部半径则无上限）且**仅与当前新段相交（不碰前段）**时才再次受击。
- **不中断**：扫射期间不因目标阵亡而中止，也不执行目标检查（继续指向已死目标，移动闲置）；最后一段打击后的下一帧恢复检查并释放死锁。

## 护盾交互

不穿盾的扫射：
- **射程判定**：锁定目标在护盾内时，锁定目标与护盾中心任一进入射程即视为在射程内；护盾破碎后改测锁定目标。
- **护盾拦截**：若当次打击区域的起点、中点或终点（**在目标空间域高度上**，空中取 `IFightSetting.GetAirHeight`，而非压平到地面）落入不包含施放者的敌方护盾（含 Barrier），则本段改为仅对护盾造成伤害，不伤及任何单位；否则跳过受盾保护的单位。

## 扫射科技

`SweepSkillIntensifyTech`（如 Abyss 的 Vertical Sweep）通过 `SweepSkillIntensifyEffectProvider` 动态改写条带长度、宽度、是否垂直、是否反向与是否禁用交替方向（Vertical Sweep 改为沿连线单向扫射并提高伤害）。科技被禁用时 `TryApply(false)` 还原基线，重新启用时再次应用；进行中的扫射自下一帧起读取更新值。

## 锚点

- 条带几何、重合朝向回退与线段相交：`FightSweepSkill.CreateAttackArea`、`FightTransform.GetLookDirection`、`FQuaternion.AngleAxis`、`FQuaternion.op_Multiply`、`LineRange.Overlaps`、`LineRange.Contains`、`RectRange.Contains`、`FightUtility.CalculateIsDistanceFromPointToLineBiggerThanValue2D`、`FightUtility.IsLinePassThroughRect`、`FightUtility.CalculateIntersection`
- 分段推进、计数与半径命中上限：`SweepAttackPerformer.Start`、`SweepAttackPerformer.FirstPrepare`、`SweepAttackPerformer.TryPerformEffect`、`SweepAttackPerformer.Perform`、`SweepAttackPerformer.IsInterruptedByInvalidTarget`、`SweepAttackPerformer.IsEnableCheckTarget`、`SweepSkillData.GetMaxDamageTimesByRadius`、`DamageEffect.PerformInRange`、`RangeTargetCalculator.CalculateRangeActorsInFightRangeInternal`、`SkillAttackController.PerformAttack`、`SkillAttackController.ChangeToNextPhase`、`SkillAttackController.ResetTotalAttackCount`、`SkillAttackController.totalAttackCount`
- 护盾高度拦截、科技改写与武器旋转：`FightSweepSkill.CheckIsLockTargetInEnergyShield`、`SkillAttackRangeChecker.IsAttackTargetInAttackRange`、`FightCalculator.IsFightRangeInEnergyShield`、`IFightSetting.GetAirHeight`、`FightCalculator.IsActorInEnergyShield`、`FightSkill.IsActorProtectedByEnergyShield`、`SweepSkillIntensifyEffectProvider`、`FightSweepSkill.ChangeLength`、`FightSweepSkill.ChangeWidth`、`FightSweepSkill.ChangePerpendicular`、`FightSweepSkill.ChangeReverse`、`FightSweepSkill.ChangeDisableDirectionChange`、`FightWeapon.rotateType`

## 未确立

- 护盾多次受扫射是否受半径命中上限约束、带非零 `damage_delay`/反向/改尺寸的扫射科技以及单段内多目标受击先后顺序均未在当前构建中单独验证。
