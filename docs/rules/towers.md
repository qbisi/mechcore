# 能量塔与倒塔减益（Towers）

每方拥有能量塔（Energy Tower）与研究中心（Research Center）两座固定塔，战前可强化、倒塌时施加全队减益，且己方巨型地面单位会自动绕行。配置表位于 [`catalogs/maps.json`](../../catalogs/README.md)（`tower`）。

## 强化与注册顺序

- 文档 `tower_strengthen_levels` 在双方均按 `[0 = Energy Tower, 1 = Research Center]` 记录等级 `0..=4`；每级累加 `towerStrengthenDatas.life` 并决定倒塔减益行（0 级取默认生命与默认减益）。
- 战斗加载按地图 `BuildingManager.buildings` 顺序注册塔进入 `activeActors` 与目标四叉树（红方 Research Center 排在 Energy Tower 之前），影响等分索敌平局归属。

## 倒塔减益的写入与叠加

- 塔归零后入队 `DeadEffectSystem`，待当帧 `FightCoreSystem` 与 `ProjectileSystem` 全部更新完毕后由 `DeadEffectSystem.Update` 触发 `OnDead` → `OnTowerDestoryed` → `BuildingSystem.OnTowerDestroyed`，经单次 `BuffSystem.AddBuff` 写入己方（`addBufToOwner`）存活单位列表。
- **生效时机**：倒塔当帧剩余结算及已落弹道均无减益；减益自下一帧起计数（`BuffManager.Update` 位于单位/建筑更新末尾），胜负已决后不再推进，战斗结束时先清单位再清建筑上的残留减益。在途弹道命中时实时读取发射者当前伤害（减益消失或发射者阵亡清 Buff 后恢复全额伤害）。
- **组合与刷新**：减益同时修正移速、输出伤害与受击增伤，写入普通 `buffDatas`（与油/酸等其他分组 Buff 按增强累加、减益连乘组合，阵亡时后入先清）并额外写入 `towerBuffDatas`（专供次生伤害读取，见 [damage_and_defense.md](damage_and_defense.md#次生伤害secondary-damage)）。同方第二座塔在减益期间倒塌时不叠倍率，而是因 `isAdditiveMode` 延长持续时间（`Buff.Reset`）。
- **共享死亡序**：`DeadEffectSystem` 按共享死亡序回调，若塔先于触发 Buff 召唤的死亡单位结算，后者生成的召唤物不继承倒塔减益；科技亡语召唤在更早的控制器阶段已入队，可继承。倒塔视同普通单位阵亡（不同于 `FightConstruction`），攻击者可正常重搜。RVO 停步攻击仍传开战 `_maxSpeed`，移动时才传减速后的速度。

## 建筑承受倒塔减益

- `FightTeam.activeActors` 初始顺序为：己方部署单位 → 水晶 → 建筑（各自按 `ActorComparer` 排序），战中新增或转阵营单位追加在后；故倒塔减益按“部署单位 → 建筑 → 战中新增单位”顺序施加。
- 当 Buff 行 `canAffectConstruction` 与建筑行 `canBeEffectedByTowerBuff` 均置位时（炮台为真、防御城墙为假），建筑同样承受减益：炮台伤害降为 0.1 倍、受击增伤，阵亡时在 `building_destroyed` 之前清除减益（其仍在飞行的弹道落地读回全额伤害）。

## 巨型地面单位绕己方塔

非飞行巨型单位使用 `SimplePathFindingController`：有锁定移动时，若己方存活塔在距自身 `3 × 单位半径`（边到边）内且位于通向目标、宽 `max(单位半径, 塔半径)` 的条带内（条带以 `FVector2.AngleRad` / `FPoint.Sin` 定点近似判定），则改向距自身 `2 × 单位半径`、垂直于塔且朝塔偏转至多 `60°` 的绕行点（取列表中首座命中塔）。

因原生缓存目标位置时将深度 `z` 误写为 0（`FVector3.op_Implicit`），偏离中线的目标每步都重新计算绕行点；只要己方仍有任意塔存活便持续检测，仅当己方双塔全毁后 `checkCount = -1` 永久停检。

## 锚点

- 倒塔死亡序、Buff 派发与清除：`DeadEffectSystem.Update`、`FightTower.OnDead`、`FightCrystal.OnDead`、`FightMech.OnDead`、`BuffManager.OnMechDead`、`DeadSummonController.PerformDeadEffect`、`FightConstruction.OnDead`、`FightConstruction.ExitFight`、`FightConstruction.Update`、`FightMech.Update`、`BuffManager.Clear`、`BuffManager.RemoveBuff`、`BuffManager.Update`、`BuffManager.AddData`、`BuffManager.IsTowerBuff`、`BuffManager.GetAmplifyDamageAddRate`、`BuffManager.GetTowerBuffDamageChangeAddRate`、`Buff.RemoveEffect`、`Buff.Reset`
- 实体注册序与模块序：`FightTeam.PrepareActors`、`FightTeam.AddActor`、`FightTeam.ActiveMech`、`FightTeam.DeactiveMech`、`FightTeamController.OnTowerDestoryed`、`BuildingSystem.OnTowerDestroyed`、`BuildingSystem.SetAddTowerBuffTarget`、`TowerDefaultData.addBufToOwner`、`BuffData.canAffectTower`、`BuffData.canAffectConstruction`、`ConstructionData.CanBeEffectedByTowerBuff`、`FightActor.ReduceLife`、`DeadEffectSystem.OnActorDead`、`DeadEffectSystem.deadActors`、`FightController.AddModules`、`FightingState.Update`
- 巨型单位绕塔寻路：`MotionController.MotionController`、`MotionController.Move`、`ISkillOwner.IsEnableAvoidanceAssist`、`MechData.IsEnableAvoidanceAssist`、`MechData.mechType`、`MechData.isFly`、`PathFindingController.CalculateNextPoint`、`IMoveBehaviour.IsStaticTarget`、`SimplePathFindingController.CalculateNextPoint`、`SimplePathFindingController.IsAvoidancePointAvaliable`、`SimplePathFindingController.FindAvoidanceActor`、`SimplePathFindingController.GetNeighbours`、`SimplePathFindingController.CalculateAvoidancePoint`、`SimplePathFindingController.checkCount`、`SimplePathFindingController.EnableAvoidanceCheck`、`LineRange.Contains`、`FPlane.GetSide`、`FQuaternion.AngleAxis`、`FVector3.op_Implicit`、`FVector2.ToVector3XZ`、`FVector2.AngleRad`、`FPoint.RawSqrt`、`FPoint.Acos`、`FPoint.Sin`、`FightUtility.Radian90`

## 未确立

- 触发 `SimplePathFindingController.EnableAvoidanceCheck` 与终局清 Buff 顺序的精确调用者尚未在调用图中闭合。
- 塔自身吃 Buff、除炮台外其他建筑吃倒塔减益、倒塔当帧直接近/直击命中无减益以及延长倒塔时间的军官尚未实测覆盖。
