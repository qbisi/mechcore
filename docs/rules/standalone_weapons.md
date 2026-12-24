# 独立多武器单位（Standalone Weapons）

本规则描述 `weapons.mode: standalone` 单位（Mountain、War Factory）的独立技能批、受限射界旋转、静息朝向索敌以及炮塔与移动跟随规则。配置位于 `catalogs/units.json`。

## 独立主技能批

`MechData.weaponMode == Standalone` 由 `FightSkillFactory.Create` 构造 `FightSkillBatch`，为每门武器创建一个独立主技能（不归属 `SkillGroup`，无编组共享射程 `+10 m` 或兄弟槽互斥）：

- 每门武器独立索敌（随 `PreCalculate` 预备）、独立锁定、独立连发与测角，且各自在自身技能更新中开火（无需等待移动进入攻击态）。
- 连发弹幕在首枚射出后跳过目标检查与快切（`ProjectileMultiAttackPerformer.IsEnableCheckTarget` 仅在 `performIndex == 0` 为真），目标阵亡仍射完剩余弹幕。
- 对外汇总接口返回首个非空武器的答案（`GetLockTarget`、`IsAttackTargetInAttackRange`）；`RotateWeaponTo` 为空操作，移动控制器不转任何武器。

## 射界与静息朝向索敌

- 每门武器有相对挂载点（Mountain 挂炮塔 `mechBody`，War Factory 挂底盘根节点）的默认角 `defaultAngle`；`rotateAngleLeft`/`rotateAngleRight` 均非负时为 `RotationLimitFightTransform` 受限武器，任一负值则自由旋转。
- 武器在技能状态更新**之后**按自身转速（或单位转速）转向本技能锁定，再用 `ClmapRotation` 钳制在以父节点**本帧旋转前**朝向为基准的射界内；因此可攻击性检查看到的是上一帧的武器朝向。开战预搜索（`PresearchTargetController`）由首枪索敌并令单位与全枪对齐该朝向（不设攻击目标，首帧空闲更新再检城墙）。
- 启用 `useDefaultRotationSearchTarget` 时，索敌按各枪**静息默认朝向**评分；受限武器过滤掉超出“射界左右各扩半攻角”的候选（自由旋转武器不裁剪但仍按静息角评分）。

## 炮塔与移动控制

炮塔仅在移动状态机中转向目标方向，控制权取决于单位是否启用自主索敌（`isEnableMechSearchTarget`）：

### 自主索敌单位（War Factory）

- `MechSearchTargetController.Update` 在每帧技能更新前运行：当首枪处于攻击态、或当前锁定存活且冷却未尽时仅倒计时，否则每 11 帧重新索敌（直接按敌方 `actors` 列表序遍历评分，不经空间树，保留列表平局序，无合适目标时回退任意存活敌人含塔）。
- 任何主技能均不改写单位锁定；移动与炮塔仅跟随单位自主锁定：距目标小于 `主射程 - 1 m`（不检锁定可见度，潜地后仍可维持攻击态）或任一锁定同目标的非空闲技能存在时进入攻击；若目标被战场护盾覆盖则行进至距护盾变换（随身盾取宿主、放置盾取零半径中心）小于主射程。胜负已决后技能丢锁，单位自主锁定保留至最终退场。

### 非自主索敌单位（Mountain）

- 移动初始绑定首枪；当某枪索敌结束且当前控制移动的枪未持有锁定，则改由该枪接管移动（并同步发布其锁定）。
- 移动、空闲回退（`AutoMoveBehaviour`）与炮塔转向均跟随该控制枪的锁定与射程（含护盾攻击点）；其余武器独立开火互不牵制。

## 锚点

- 独立技能批与连发：`FightSkillFactory.Create`、`FightSkillBatch.Init`、`FightSkillBatch.GetLockTarget`、`FightSkillBatch.IsAttackTargetInAttackRange`、`FightSkillBatch.RotateWeaponTo`、`FightSkillBatch.GetSkills`、`FightSkillBatch.SearchLockTarget`、`FightSkill.GetAttackRange`、`FightSkill.CanStartAttack`、`SkillIdleState.TryPerform`、`SkillIdleState.TryStartAttack`、`ProjectileMultiAttackPerformer.IsEnableCheckTarget`、`SkillAttackState.Update`
- 射界旋转与静息索敌：`FightWeapon.rotateType`、`SkillData.weaponMountNode`、`SkillData.extraWeaponRotateSpeed`、`RotationLimitFightTransform.RotateTo`、`RotationLimitFightTransform.CalculateDefaultRotation`、`RotationLimitFightTransform.CalculateRotationRange`、`FightUtility.ClmapRotation`、`FightSkill.Update`、`FightSkillBase.IsUseDefaultRotationSearchTarget`、`ScoreRatingTargetSelector.Selector.CalculateRotationData`、`FightCoreSystem.PreCalculate`、`PresearchTargetController.SearchTarget`、`FightMech.UpdateRotation`
- 炮塔、移动控制与自主索敌：`MotionAttackState.AttackRotate`、`MotionAttackState.Update`、`MotionMoveState.Update`、`MotionController.CalculateTargetDirection`、`MotionController.SetAttacker`、`MotionController.ChangeToAutoMove`、`AutoMoveBehaviour.GetTargetPosition`、`AutoMoveBehaviour.IsActive`、`AutoMoveBehaviour.IsIdle`、`AutoMoveBehaviour.IsLockTargetInTouchRange`、`FightMech.RotateBodyTo`、`FightMech.SetMotionAttackerAfterSkill`、`FightMech.SetAttacker`、`FightMech.ChangeLockTarget`、`FightSkill.SearchLockTarget`、`FightSkill.ChangeLockTarget`、`FightSkill.ExitFight`、`FightSkill.GetLockTarget`、`MechSearchTargetController.Update`、`MechSearchTargetController.SearchLockTarget`、`OpponentController.actors`、`SearchTargetController.CanStartSearch`、`MechData.isEnableMechSearchTarget`、`IAttacker.IsActorInAttackRange`、`IAttacker.IsAttackTargetInAttackRange`、`SkillStateController.IsIdleState`、`FightCalculator.IsActorInEnergyShield`、`FightEnergyShield.GetFightTransform`、`FightTransform.Distance2D`、`FightTransform.radius`

## 未确立

- Mountain 多枪切换移动控制权的精确源码路径（尤其与 `extra_weapons.md` 接管逻辑是否同源）尚待进一步核对。
- War Factory 自主索敌在同帧是否依赖帧初预备坐标，以及 Mountain/War Factory 专属科技与改射界装备尚未覆盖。
