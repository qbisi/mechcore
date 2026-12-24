# 弹道与连发（Projectiles）

本规则描述常规弹道的瞄准钳制、追踪与偏移、均匀分配连发、起飞爬升、抵达销毁条件以及武器索引。弹道与护盾、拦截装置和地图水晶的交互分别见 [contraptions.md](contraptions.md) 与 [map.md](map.md)。

## 瞄准点、追踪与偏移

- **射程钳制（`CalculateAttackPosition`）**：连发首弹、无偏移连发每弹及均匀分配每目标均将瞄准向量按 `FVector3.ClampMagnitude` 限制在“技能射程 + 双方半径”内（均匀分配另加 `extraSearchRange`；仅一方飞行时取水平射程与空中高度的斜边；仅对空技能取空中高度）。对建筑同样按实时相对位置重算。
- **偏移与顺序**：带 `randomTargetRange` 的连发在起手时一次性抽取全部偏移——单武器按**后抽先落**消费；双武器按 3D 武器到目标连线左右平分并按视角排序。
- **实时追踪开关**：爬升结束后，每帧实时查询 `FightSkill.IsLockTarget`（读取当前 `DataSet`，故战中禁科技可让在途弹道转为追踪，且沿用发射时缓存的偏移而非归零）。已死目标不再追踪，飞向起手锚定点；无偏移连发每弹按发射当刻目标位置起飞。
- **目标域锁定**：弹道创建时保存 `targetType`（仅对空保留空，否则取当时目标 `IsFly`，无目标取双域）供范围溅射使用，不受目标起降改变；无溅射单体命中则直接按主目标结算（不因目标换域失效，但若目标已转至发射方阵营则跳过，先于护盾判定）。

## 均匀分配连发（`isEvenlyAllocated`）

- 首弹 `Prepare` 时用 `2 × (range + extraSearchRange)` 方形查询敌方单位、塔与树内建筑（全可见，不排除建筑），无结果则取原攻击目标。
- 用本方随机流 `ShuffleSync` 打乱后均分弹数，余数逐一随机补分，再逐轮以 `RandomInsideSphere` 抽取偏移。
- 每弹发往列表首个存活目标并轮转至队尾（跳过已死目标、双武器交替发射）；全员阵亡时保持 `lastAttackPos` 并现抽新偏移（`ProjectileSystem.Create` 在空目标时回退技能原攻击目标或锁定而不检存亡，但爬升距离仍测至 `lastAttackPos`）。

## 起飞爬升、越界销毁与死目标释放

- **起飞爬升**：带 `pre_fly_height` 的弹道先竖直匀速爬升至 `min(pre_fly_height, pre_fly_height × dist_to_aim / range)`（`dist_to_aim` 在每弹创建时从拥有者当前位置测至未加随机偏移的瞄准点，最后一步整步跨过）。弹道速度为行配置加技能修正值（如 Grenade Launcher `-140`）。
- **连发不中断**：连发途中不执行目标检查（目标走出射程或穿弧仍射完并跟踪，末弹离手次帧才复检）。
- **死目标释放**：无溅射弹道或 `isSimulateMode = true` 弹道在抵达时若目标已失效（`!IsValidTarget`），直接销毁不产生伤害、溅射或护盾吸收；普通非模拟溅射弹道仍原地爆炸。
- **追踪弹道超距销毁**：`isLockTarget = true` 弹道每帧抵达前检查距拥有者 3D 距离是否超过发射时记录的“双半径 + 射程”（仅一方**当前**飞行时取与 `70 m` 高度的斜边——死亡目标取消 Land Cruiser 变回空中可缩短追击上限），超距直接无伤销毁。
- **武器索引**：录制按构建原生武器索引标记瞄准与发射（如 Hound 为 `2`，Sabertooth 为 `0`、`2`）。

## 锚点

- 弹道初始化、追踪、目标域与抵达判定：`FightProjectile.Init`、`FightProjectile.Update`、`FightProjectile.GetTargetType`、`FightProjectile.PerformDamage`、`FightProjectile.CheckIsHitEnergyShield`、`FightProjectile.CalculateMaxMoveDistance`、`FightProjectile.GameRiver.Fight.IDamageProvider.GetMainTarget`、`FightSkillBase.GetAttackTargetType`、`FightCalculator.IsInRange3D`、`FightActor.IsValidTarget`、`IProjectileDataSource.GetSplashRange`、`IProjectileDataSource.IsSimulateMode`、`FightMech.IsFly`、`FlyTechEffectProvider.DoDeactive`、`FPoint.Sqrt`、`DamagePerformer.Perform`、`DamagePerformer.PerformSingleEffect`
- 爬升与射程缩放：`ProjectileSystem.Create`、`IProjectileSkillData.GetPreFlyHeight`、`ProjectileFlyData.GetPosition`

## 未确立

- 均匀分配连发同帧击杀与剩余弹道共享列表的微观结算序、偏移超出溅射半径导致纯空爆的专项夹具、以及非普通弹道子类的完整行为尚未闭环。
