# 炮台行为（Turrets）

本规则覆盖标准 1v1 布局可放置的两座攻击建筑（Rapid-Fire Turret、Anti-Armor Turret，基础定时均为 0、仅对地）的索敌、旋转、弹匣装填、开火与免疫修正规则；建筑实体与城墙阻挡见 [constructions.md](constructions.md)，数据位于 `catalogs/maps.json`（`constructions`）。

## 建筑技能模型与即时索敌

- `FightConstruction.Update` 仅依次运行 `ConstructionSearchTargetController` 与 `SkillManager`（无移动状态机、无独立主体转向）；仅 `IsEnableSearchTarget` 为真的建筑会索敌（建筑自身锁定不驱动开火，武器遵循技能自身锁定）。
- **无帧初预计算**：`FightCoreSystem.PreCalculate` 仅预备单位技能，不预备建筑；因此炮台索敌始终使用**更新当刻的实时位置**（后更新方能锁定同帧已走入射程的敌方单位）。
- **射角窗口惩罚**：炮台技能在 `CalculateScore` 中以“武器当前朝向 ± 攻击半角（20°）”为窗口（跨 0° 回绕），处于射程内但偏出该窗口的候选同样承受超射程惩罚（单位普通索敌窗口为全周 `0..360°`）。
- **独立武器转向**：炮台技能采用 `Standalone` 武器模式，在技能状态更新**之后**以建筑 `rotate_speed` 转向锁定目标，故本帧射角检查看到的是上一帧朝向。锁定目标边到边进入射程且处于射角内时进入攻击态，下一帧发射首弹。

## 开战初始朝向

开战时 `BattleSystem.OnFightStart` 经 `TerritoryManager.RefreshConstructionDirection` 为每个非阻挡建筑初始化朝向：先置为己方攻击朝向（`PlayerTerritory.GetAttackFacing`），再由 `UnitDirectionCalculator.Calculate` 用 `ScoreRatingTargetSelector` 在敌方合格目标中选出评分最优者并**直接赋值角度**（不经 `RotateTo` 限速，并同步刷新武器朝向）：

- **合格目标**：敌方能量塔、非阻挡可攻击建筑（炮台不含城墙），以及满足 `MechTeam.IsOldUnit`（`roundCount > 0`）的敌方对地旧单位（当回合购买/增援及第 1 回合开局部队均非旧单位）。
- **准备位置（`recordPosition`）**：计算距离与角度均读取目标的 `FightTransform.recordPosition`——留存旧单位即使在部署期移动过仍按回合初位置评分；回合初由军官发放的小队虽为 `IsOldUnit`，其 `recordPosition` 留在棋盘原点 `(0, 0)`，导致炮台朝向地图中心；从快照恢复的小队则按实际位置。

## 弹匣、随机间隔、快切与归属

- **随机间隔**：从己方随机流抽取（入场抽一次、每次开火抽一次，排在己方全部单位之后）；范围掩码保留 2 的幂次最高位（如范围 `2`）。
- **弹匣与装填**：开战满弹；末发射出后的下一帧进入 `SkillReloadingState`（保留锁定、按整帧计装填、不抽随机），装填毕回空闲再进攻击于次帧开火，跨装填间隔为 `装填帧数 + 3`。
- **快切与弹道**：锁定死亡或走出射程由 `SkillAttackableChecker` 当场重搜；超出射角则结束攻击。弹道自炮台中心地面高度飞出，造成建筑伤害与技能溅射，事件来源为该建筑。
- **不受军官/科技/塔技能影响**：建筑使用独立 `ConstructionEffectMananger`，仅加载自身主技能，不接收单位级军官、科技或能量塔技能；但受己方倒塔减益影响（见 [towers.md](towers.md#建筑承受倒塔减益)）。
- **作为锁定时按普通单位语义**：锁定炮台的攻击者在炮台倒塌时进入正常挥击收尾/重搜（不同于作为沿途障碍的城墙方块）；激光击毁所锁定炮台当帧即切为空闲。

## 锚点

- 建筑更新、即时索敌与快切：`FightConstruction.Update`、`ConstructionData.IsEnableSearchTarget`、`FightCoreSystem.PreCalculate`、`SkillStateController.PreCalculate`、`SuperDeploymentSystem.IsTravelling`、`SkillIdleState.TrySearchLockTarget`、`SkillIdleState.TryStartAttack`、`FightSkill.Update`、`SkillAttackAngleChecker.IsActorInAttackAngle`、`SkillAttackableChecker.Check`、`SkillAttackableChecker.CheckWhenLoseTarget`
- 开战初始朝向与旧单位筛选：`BattleSystem.OnFightStart`、`TerritoryManager.RefreshConstructionDirection`、`FightConstruction.UpdateRotation`、`PlayerTerritory.GetAttackFacing`、`UnitDirectionCalculator.Calculate`、`UnitDirectionCalculator.CalculateMechDirection`、`UnitDirectionCalculator.GetTargetsNormal`、`FightSkill.SelectTarget`、`ScoreRatingTargetSelector.Select`、`GroupManager.GetOpponentGroups`、`FightTeam.PrepareActors`、`OldMechTargetFilter.Check`、`AttackTargetFilter.Check`、`FightCalculator.IsValidTarget`、`UnitSystem.OnEnterDeployment`、`MechTeam.AddRoundCount`、`MechTeam.IsOldUnit`、`UnitOfficerController.AddExtraUnit`、`PlayerSnapshotController.ApplyUnitSnapshot`、`OfficerSystem.ActiveOfficerEffect`、`DistanceInPrepareCalculator.Calculate`、`AngleInPrepareCalculator.Calculate`、`FightTransform.recordPosition`、`FightTransform.GetRecordPosition2D`、`CardElement.RecordDataWhenEnterDeployment`、`CardElement.GetRecordMapElement`
- 建筑效果隔离：`BattleSystem.RecordFightEffect`、`FightEffectSystem.AddProviderDataSource`、`TeamFightEffectManager.AddProviderDataSource`、`TeamFightEffectManager.CreateConstructionEffectMananger`、`FightEffectSystem.AddConstructionProviderDataSource`、`BattleSystem.OnPlayerReleaseConstruction`

## 未确立

- 军官发小队将 `recordPosition` 留于原点的精确写入点、防御区内垂直朝向分支（`GetTargetsInRegion`）、带非零前摇/连发/冷却的建筑技能、建筑自身锁定的用途、攻击态是否重置/递减索敌计时器，以及 `>= 360°` 攻击角是否关闭角度检查均未确立。
