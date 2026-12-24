# 可部署建筑与城墙阻挡（Constructions）

本规则说明布局放置的防御建筑（Defensive Wall、Anti-Armor Turret、Rapid-Fire Turret，配置见 `catalogs/maps.json` `constructions`）在战斗中的实体拆分、碰撞与城墙拦截开火规则；炮台武器逻辑见 [turrets.md](turrets.md)。

## 实体对象、站位与足迹

- 单条 `constructions` 放置按 `count` 生成多个独立 `FightConstruction` 对象（防御城墙为 5 块独立方块，炮台为 1 个对象），每块独立持有配置血量与 `2 × radius` 包围盒，在录制中均标记为 `BuildingType.Special`（须按布局位置/血量/尺寸反推类型）。
- 防御城墙的 5 块沿放置 `z` 轴横向排开、间距 `12 m`（中块位于放置中心，总跨 `48 m`，小于部署足迹 `60 m`）；炮台位于放置中心。部署足迹（`10 × grid_column/row_count`）与战斗受击盒不同。

## 城墙碰撞、倒塌与打断

- **友军可穿、敌军受阻**：己方单位可直接穿过城墙（但方块仍占其 20 个 RVO 近邻配额再跳过 VO）；敌方单位视每块为按 `pathfinding_collider_priority` 注册的不可移动障碍并停步攻击（单块伤害不溢出至相邻块）。
- **建筑倒塌直接中止攻击**：`SkillAttackState.CheckAttackable` 对已摧毁的原始 `FightConstruction` 攻击目标直接判失败（不进入快切重搜；若实际打的是护盾则原始建筑目标为空，不触发直接失败），经 `StopAttack` 清锁、冷却后重搜。
- **转向与射程保持**：倒塌当帧后，单位移动/炮塔转向（`CalculateTargetDirection`）因 `TryGetValidAttackTarget` 返回空而立即转向背后存活锁定；但只要倒塌方块原位仍在射程内，攻击态移动仍维持攻击（被挤出射程则转移动，再进射程时入态当帧不转向）。
- **锁定失效打断对墙开火**：除自溅射、扫射与护盾目标外，执行前校验**锁定目标**有效性：锁定潜地/隐匿会打断普通打击与弹道首发射出（正在释放的连发继续）；弹道首发射出还要求锁定存活且正常可见（消失/潜行亦打断）。
- **事件序**：击毁建筑在当帧全部弹道结算后统一报告 `building_destroyed`（`damage` → 全部 `projectile_removed` → `building_destroyed`）。

## 沿途城墙拦截规则（`WallConstructionTargetChecker`）

城墙 `enableSearchTarget = false`，永远不会被主动索敌锁定，仅在 `FightSkill.SearchAttackTarget` 中因挡在攻击者与目标连线上而被设为**攻击目标**（仅对可对地技能 `IsGroundAttack` 生效，且仅筛选 `IsEnableBlock` 建筑，炮台不挡路）：

1. 在敌方存活阻挡建筑中筛选边到边进入技能射程（编组子槽含 `+10 m`）且中心距不小于 `min_range` 的方块；
2. 做原生定点线段/圆相交检测（综合宽度约 `11.5 m`，在超长斜线上 `FPoint.op_Multiply` 64 位截断回绕可能导致条带外命中），取距攻击者最近者；
3. 当锁定被护盾覆盖时改沿“到护盾中心”连线查找，并跳过位于该护盾内的方块。每帧技能更新前清空 `nearestWall` 缓存，同帧内命中后复用该缓存直至本帧结束。

- **独立武器与编组行为**：
  - 启用自主索敌（War Factory）的独立武器在遇到挡路城墙时将**锁定目标**同步改为城墙（空闲更新先检旧锁存亡与索敌，再检挡路城墙；自主索敌无常规候选时回退存活全列表含城墙）。
  - 编组技能中各槽独立检查自身挡路方块；仅齐射（`IsFusillade`）核心在自身找到方块时向兄弟槽分配（允许共享目标时同打该块，不允许则保留原目标不清空）。
- **溅射与战场技能**：对墙或对单位的范围溅射统一波及目标树内所有在半径内的敌方单位与建筑；战场技能打击与空投亦正常伤及建筑（见 [battle_skill.md](battle_skill.md#伤害打击与空投护盾)）。

## 锚点

- 建筑创建、类型与碰撞数据：`FightConstructionSystem.Create`、`GroupConstructionManager.CreateConstruction`、`FightController.CreateFightConstruction`、`ConstructionData.enableSearchTarget`、`BuildingData.EnableCollision`、`BuildingType.Special`
- 城墙拦截、缓存在途与编组分配：`FightSkill.SearchAttackTarget`、`FightSkill.GetAttackRange`、`SkillSearchTargetController.SearchTargetShield`、`WallConstructionTargetChecker.CheckWallConstruction`、`WallConstructionTargetChecker.GetNearestWall`、`WallConstructionTargetChecker.CheckWallConstructionForGroupedSkill`、`FightEnergyShield.GetFightTransform`、`FightCalculator.IsActorInEnergyShield`
- 倒塌终止、打断校验与移动转向：`SkillIdleState.TryPerform`、`SkillIdleState.TrySearchLockTarget`、`SkillIdleState.CanStartSearchTarget`、`FightSkill.CanStartSearchTarget`、`SearchTargetController.CanStartSearch`、`SkillAttackState.CheckAttackable`、`SkillAttackableChecker.Check`、`FightSkill.StopAttack`、`AttackPerformer.Update`、`AttackPerformer.IsInterruptedByInvalidTarget`、`ProjectileMultiAttackPerformer.IsInterruptedByInvalidTarget`、`SweepAttackPerformer.IsInterruptedByInvalidTarget`、`NormalAttackPerformer.IsInterruptedByInvalidTarget`、`SkillAttackController.AttackingController.Update`、`FightActor.IsValidTarget`、`MotionController.CalculateTargetDirection`、`FightSkill.TryGetValidAttackTarget`、`MotionAttackState.AttackRotate`、`MotionStopState.AttackRotate`、`MotionMoveState.Update`、`SimpleFSM.ChangeState`、`SimpleFSM.Update`

## 未确立

- 城墙 5 块 `12 m` 间距的通用公式、`11.5 m` 线宽精确来源及近似排序键、`MotionAttackState.Update` 测距的接口槽均因 dump 未命名接口槽而未完全闭合。
- 开局预设之外的手动建筑释放、体型大于方块间隙的单位穿行、敌方主动锁定炮台及摧毁建筑的经济回收规则尚未覆盖。
